//! The attribute map (M10 design D21): instances per the entity type's default supplier,
//! modifiers by id with the three operations in vanilla's order, clamping, permanent vs
//! transient modifiers, the dirty sets and NBT `attributes`.
//!
//! Like vanilla, instances are created lazily: reading a value with no instance answers the
//! supplier's base, while anything that changes an instance (a base value, a modifier, even a
//! removal that finds nothing) creates it first, and a created instance is dirty. That is why
//! a fresh player's first sync lists only the instances its first tick touched.
//!
//! The sync set is answered in `minecraft:attribute` registry order: Paper's order is the
//! iteration order of a hash set of instances, which changes from one server start to the
//! next (S19), so the suites compare each `update_attributes` as a set.

use std::collections::{BTreeMap, BTreeSet};

use plank_nbt::{Compound, Tag};

use super::definitions::{
    AttributeDefinition, default_value, definition_by_id, player_supplier, registry_id,
};
use super::{AttributeModifier, Operation};

/// The key of the attribute map.
pub const KEY: &str = "attributes";

/// `AttributeInstance`.
#[derive(Debug, Clone, PartialEq)]
pub struct AttributeInstance {
    /// The base value.
    pub base: f64,
    /// Modifiers in insertion order (`modifierById`), each with whether it is permanent (saved).
    pub modifiers: Vec<(AttributeModifier, bool)>,
}

impl AttributeInstance {
    fn new(base: f64) -> Self {
        Self {
            base,
            modifiers: Vec::new(),
        }
    }

    /// The modifier with `id`.
    pub fn modifier(&self, id: &str) -> Option<&AttributeModifier> {
        self.modifiers
            .iter()
            .map(|(modifier, _)| modifier)
            .find(|modifier| modifier.id == id)
    }

    /// `calculateValue`: every `AddValue` onto the base, then each `AddMultipliedBase` adds
    /// that sum times its amount, then each `AddMultipliedTotal` multiplies the running total
    /// by `1 + amount`; the result is clamped by the definition.
    pub fn value(&self, definition: Option<&AttributeDefinition>) -> f64 {
        let amounts = |wanted: Operation| {
            self.modifiers
                .iter()
                .filter(move |(modifier, _)| modifier.operation == wanted)
                .map(|(modifier, _)| modifier.amount)
        };
        // Folds in storage order: the floating-point result depends on it.
        let flat = amounts(Operation::AddValue).fold(self.base, |sum, amount| sum + amount);
        // Every share is of the flat value, never of the growing one.
        let shared =
            amounts(Operation::AddMultipliedBase).fold(flat, |sum, amount| sum + flat * amount);
        let compounded = amounts(Operation::AddMultipliedTotal)
            .fold(shared, |product, amount| product * (1.0 + amount));
        definition.map_or(compounded, |definition| definition.sanitize(compounded))
    }
}

/// `AttributeMap`.
#[derive(Debug, Clone, PartialEq)]
pub struct AttributeMap {
    /// The default supplier: `(registry id, base)`.
    supplier: &'static [(u16, f64)],
    /// Instances by registry id.
    instances: BTreeMap<u16, AttributeInstance>,
    /// The instances in the order they were loaded or created: the order `attributes` is
    /// written in, so a loaded list keeps Paper's order (a hash order that differs between
    /// server starts) through a load and save.
    order: Vec<u16>,
    /// `attributesToSync`: dirty syncable instances.
    to_sync: BTreeSet<u16>,
    /// `attributesToUpdate`: every dirty instance.
    to_update: BTreeSet<u16>,
}

impl Default for AttributeMap {
    fn default() -> Self {
        Self::for_player()
    }
}

impl AttributeMap {
    /// A player's map (`Player.createAttributes`).
    pub fn for_player() -> Self {
        Self::with_supplier(player_supplier())
    }

    /// A map over `supplier` (an entity type's default attributes, `(registry id, base)`).
    pub fn with_supplier(supplier: &'static [(u16, f64)]) -> Self {
        Self {
            supplier,
            instances: BTreeMap::new(),
            order: Vec::new(),
            to_sync: BTreeSet::new(),
            to_update: BTreeSet::new(),
        }
    }

    fn supplier_base(&self, id: u16) -> Option<f64> {
        self.supplier
            .iter()
            .find(|(attribute, _)| *attribute == id)
            .map(|(_, base)| *base)
    }

    /// `hasAttribute`: an instance exists or the supplier knows the attribute.
    pub fn has_attribute(&self, name: &str) -> bool {
        registry_id(name)
            .is_some_and(|id| self.instances.contains_key(&id) || self.supplier_base(id).is_some())
    }

    /// The instance of `name`, if it was created.
    pub fn instance(&self, name: &str) -> Option<&AttributeInstance> {
        self.instances.get(&registry_id(name)?)
    }

    /// The instance of `name`, created from the supplier if needed (`getInstance`): used to
    /// compare a recomputed map with the last one sent, so an attribute whose modifiers were
    /// all removed still reports its base. `None` when the supplier lacks the attribute.
    pub fn ensure_instance(&mut self, name: &str) -> Option<&AttributeInstance> {
        self.instance_mut(name).map(|(_, instance)| &*instance)
    }

    /// `getInstance`: the instance of `name`, created from the supplier (and marked dirty) if
    /// needed; `None` when the supplier lacks the attribute.
    fn instance_mut(&mut self, name: &str) -> Option<(u16, &mut AttributeInstance)> {
        let id = registry_id(name)?;
        if !self.instances.contains_key(&id) {
            let base = self.supplier_base(id)?;
            self.instances.insert(id, AttributeInstance::new(base));
            self.order.push(id);
            self.mark_dirty(id);
        }
        self.instances.get_mut(&id).map(|instance| (id, instance))
    }

    fn mark_dirty(&mut self, id: u16) {
        self.to_update.insert(id);
        if definition_by_id(id).is_some_and(|definition| definition.syncable) {
            self.to_sync.insert(id);
        }
    }

    /// `getInstance` for its side effect: creates the instance of `name` (dirty) if the
    /// supplier has it.
    pub fn touch(&mut self, name: &str) {
        let _ = self.instance_mut(name);
    }

    /// `getValue` of `name`: the instance's value, else the supplier's base, else the
    /// attribute's player default.
    pub fn value(&self, name: &str) -> f64 {
        let Some(id) = registry_id(name) else {
            return default_value(name);
        };
        let definition = definition_by_id(id);
        if let Some(instance) = self.instances.get(&id) {
            return instance.value(definition.as_ref());
        }
        self.supplier_base(id).map_or_else(
            || definition.map_or(0.0, |definition| definition.default),
            |base| definition.map_or(base, |definition| definition.sanitize(base)),
        )
    }

    /// `getBaseValue` of `name`.
    pub fn base(&self, name: &str) -> f64 {
        let Some(id) = registry_id(name) else {
            return default_value(name);
        };
        self.instances.get(&id).map_or_else(
            || {
                self.supplier_base(id).unwrap_or_else(|| {
                    definition_by_id(id).map_or(0.0, |definition| definition.default)
                })
            },
            |instance| instance.base,
        )
    }

    /// `setBaseValue` of `name` (dirty only when it changes).
    pub fn set_base(&mut self, name: &str, base: f64) {
        let Some((id, instance)) = self.instance_mut(name) else {
            return;
        };
        if instance.base.to_bits() != base.to_bits() {
            instance.base = base;
            self.mark_dirty(id);
        }
    }

    /// Resets the base of `name` to the supplier's (`/attribute ... base reset`); the new base.
    pub fn reset_base(&mut self, name: &str) -> Option<f64> {
        let base = self.supplier_base(registry_id(name)?)?;
        self.set_base(name, base);
        Some(base)
    }

    /// `addTransientModifier` (`permanent` false) or `addPermanentModifier` on `name`. A
    /// modifier with the same id is replaced in place (`addOrUpdateTransientModifier`); the
    /// instance is dirty when anything changed.
    pub fn add_modifier(&mut self, name: &str, modifier: AttributeModifier, permanent: bool) {
        let Some((id, instance)) = self.instance_mut(name) else {
            return;
        };
        let changed = match instance
            .modifiers
            .iter_mut()
            .find(|(existing, _)| existing.id == modifier.id)
        {
            Some(entry) if entry.0 == modifier && entry.1 == permanent => false,
            Some(entry) => {
                *entry = (modifier, permanent);
                true
            }
            None => {
                instance.modifiers.push((modifier, permanent));
                true
            }
        };
        if changed {
            self.mark_dirty(id);
        }
    }

    /// `removeModifier(id)` on `name` (the instance is created first, like `getInstance`);
    /// `true` when it was there. Dirty only when something was removed.
    pub fn remove_modifier(&mut self, name: &str, id: &str) -> bool {
        let Some((attribute, instance)) = self.instance_mut(name) else {
            return false;
        };
        let before = instance.modifiers.len();
        instance.modifiers.retain(|(modifier, _)| modifier.id != id);
        let removed = instance.modifiers.len() != before;
        if removed {
            self.mark_dirty(attribute);
        }
        removed
    }

    /// Whether `name` has a modifier `id`.
    pub fn has_modifier(&self, name: &str, id: &str) -> bool {
        self.modifier(name, id).is_some()
    }

    /// The modifier `id` of `name`.
    pub fn modifier(&self, name: &str, id: &str) -> Option<&AttributeModifier> {
        self.instance(name)?.modifier(id)
    }

    /// `addTransientAttributeModifiers`: each modifier replaces the one with its id (removed,
    /// then appended), so every listed instance becomes dirty.
    pub fn add_transient_modifiers(&mut self, modifiers: &[(String, AttributeModifier)]) {
        for (name, modifier) in modifiers {
            let Some((id, instance)) = self.instance_mut(name) else {
                continue;
            };
            instance
                .modifiers
                .retain(|(existing, _)| existing.id != modifier.id);
            instance.modifiers.push((modifier.clone(), false));
            self.mark_dirty(id);
        }
    }

    /// `removeAttributeModifiers`: removes each listed modifier by id from the instances
    /// that exist; it creates none, so an attribute nothing else looked up stays unsaved.
    pub fn remove_modifiers(&mut self, modifiers: &[(String, AttributeModifier)]) {
        for (name, modifier) in modifiers {
            if self.instance(name).is_some() {
                self.remove_modifier(name, &modifier.id);
            }
        }
    }

    /// Queues the syncable attribute `name` for the next tracker pass without changing it
    /// (nothing for `refreshDirtyAttributes` to react to).
    pub fn mark_for_sync(&mut self, name: &str) {
        if let Some(id) = registry_id(name)
            && definition_by_id(id).is_some_and(|definition| definition.syncable)
        {
            self.to_sync.insert(id);
        }
    }

    /// The syncable attributes changed since the last call (`getAttributesToSync`, drained),
    /// in registry order.
    pub fn take_dirty(&mut self) -> Vec<String> {
        std::mem::take(&mut self.to_sync)
            .into_iter()
            .filter_map(definition_by_id)
            .map(|definition| definition.name.to_owned())
            .collect()
    }

    /// Every attribute changed since the last call (`getAttributesToUpdate`, drained: what
    /// `refreshDirtyAttributes` reacts to, such as a lower maximum health), in registry order.
    pub fn take_changed(&mut self) -> Vec<String> {
        std::mem::take(&mut self.to_update)
            .into_iter()
            .filter_map(definition_by_id)
            .map(|definition| definition.name.to_owned())
            .collect()
    }

    /// `getSyncableAttributes` (the pairing snapshot): every created syncable instance, in
    /// registry order.
    pub fn syncable_instances(&self) -> Vec<(&'static str, &AttributeInstance)> {
        self.syncable_entries()
            .map(|(_, name, instance)| (name, instance))
            .collect()
    }

    /// [`AttributeMap::syncable_instances`] with each attribute's registry id, so that a
    /// packet builder does not look the id up by name again.
    pub fn syncable_entries(
        &self,
    ) -> impl Iterator<Item = (u16, &'static str, &AttributeInstance)> {
        self.instances.iter().filter_map(|(&id, instance)| {
            let definition = definition_by_id(id)?;
            definition
                .syncable
                .then_some((id, definition.name, instance))
        })
    }

    /// Every created instance, in registry order.
    pub fn instances(&self) -> impl Iterator<Item = (&'static str, &AttributeInstance)> {
        self.instances.iter().filter_map(|(&id, instance)| {
            definition_by_id(id).map(|definition| (definition.name, instance))
        })
    }

    /// Reads `attributes` (`AttributeMap.apply`): each known attribute the supplier has gets
    /// its base and permanent modifiers; unknown ones are skipped. Loaded instances are dirty.
    pub fn from_nbt(nbt: &Compound) -> Self {
        let mut map = Self::for_player();
        map.load(nbt);
        map
    }

    /// Applies the `attributes` list of `nbt` onto this map.
    pub fn load(&mut self, nbt: &Compound) {
        let Some(list) = nbt.list(KEY) else {
            return;
        };
        for entry in list {
            let Tag::Compound(entry) = entry else {
                continue;
            };
            let Some(name) = entry.string("id").and_then(normalize_id) else {
                continue;
            };
            // An attribute only the other version has is unknown here.
            if plank_data::registry::id_in_version("minecraft:attribute", &name).is_none()
                || self.instance_mut(&name).is_none()
            {
                continue;
            }
            if let Some(base) = entry.double("base") {
                self.set_base(&name, base);
            }
            for modifier in entry.list("modifiers").unwrap_or(&[]) {
                let Tag::Compound(modifier) = modifier else {
                    continue;
                };
                let (Some(id), Some(amount), Some(operation)) = (
                    modifier.string("id").and_then(normalize_id),
                    modifier.double("amount"),
                    modifier.string("operation").and_then(Operation::from_name),
                ) else {
                    continue;
                };
                self.add_modifier(&name, AttributeModifier::new(id, amount, operation), true);
            }
        }
    }

    /// Writes `attributes` (`save`): every instance with its base and permanent modifiers,
    /// loaded ones in the loaded order, then the others in the order they were created;
    /// `modifiers` is left out when empty.
    pub fn write_nbt(&self, out: &mut Compound) {
        let list = self
            .order
            .iter()
            .filter_map(|id| {
                let definition = definition_by_id(*id)?;
                Some((definition.name, self.instances.get(id)?))
            })
            .map(|(name, instance)| {
                let mut entry = Compound::new();
                entry.insert("id", name);
                entry.insert("base", instance.base);
                let modifiers: Vec<Tag> = instance
                    .modifiers
                    .iter()
                    .filter(|(_, permanent)| *permanent)
                    .map(|(modifier, _)| {
                        let mut tag = Compound::new();
                        tag.insert("id", modifier.id.as_str());
                        tag.insert("amount", modifier.amount);
                        tag.insert("operation", modifier.operation.name());
                        Tag::Compound(tag)
                    })
                    .collect();
                if !modifiers.is_empty() {
                    entry.insert("modifiers", Tag::List(modifiers));
                }
                Tag::Compound(entry)
            })
            .collect();
        out.insert(KEY, Tag::List(list));
    }
}

/// An identifier as stored: `minecraft:` added to a bare path.
fn normalize_id(id: &str) -> Option<String> {
    if id.is_empty() {
        None
    } else if id.contains(':') {
        Some(id.to_owned())
    } else {
        Some(format!("minecraft:{id}"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::definitions::names;
    use super::*;

    fn modifier(id: &str, amount: f64, operation: Operation) -> AttributeModifier {
        AttributeModifier::new(id, amount, operation)
    }

    fn ids(map: &AttributeMap, name: &str) -> Vec<String> {
        map.instance(name)
            .unwrap()
            .modifiers
            .iter()
            .map(|(m, _)| m.id.clone())
            .collect()
    }

    #[test]
    fn three_operations_in_order() {
        let mut map = AttributeMap::for_player();
        map.set_base(names::ATTACK_DAMAGE, 2.0);
        // Inserted out of order: the operations still apply add, multiply base, multiply total.
        let ad = names::ATTACK_DAMAGE;
        map.add_modifier(
            ad,
            modifier("t:total", 0.5, Operation::AddMultipliedTotal),
            false,
        );
        map.add_modifier(
            ad,
            modifier("t:base", 1.0, Operation::AddMultipliedBase),
            false,
        );
        map.add_modifier(ad, modifier("t:add", 3.0, Operation::AddValue), false);
        map.add_modifier(
            ad,
            modifier("t:base2", 0.5, Operation::AddMultipliedBase),
            false,
        );
        map.add_modifier(
            ad,
            modifier("t:total2", 1.0, Operation::AddMultipliedTotal),
            false,
        );
        // (2 + 3) = 5; 5 + 5 × 1 + 5 × 0.5 = 12.5; × 1.5 × 2 = 37.5.
        assert_eq!(map.value(ad), 37.5);
        assert_eq!(map.base(ad), 2.0);
        // The modifiers stay in insertion order (the wire order).
        assert_eq!(
            ids(&map, ad),
            ["t:total", "t:base", "t:add", "t:base2", "t:total2"]
        );
    }

    #[test]
    fn clamping_by_definition() {
        let mut map = AttributeMap::for_player();
        map.add_modifier(
            names::ARMOR,
            modifier("t:a", 45.0, Operation::AddValue),
            false,
        );
        assert_eq!(map.value(names::ARMOR), 30.0);
        map.set_base(names::MAX_HEALTH, 0.0);
        assert_eq!(map.value(names::MAX_HEALTH), 1.0);
        map.set_base(names::MAX_HEALTH, f64::NAN);
        assert_eq!(map.value(names::MAX_HEALTH), 1.0);
        map.set_base(names::MAX_HEALTH, 4000.0);
        assert_eq!(map.value(names::MAX_HEALTH), 1024.0);
        // Values without an instance come from the supplier.
        assert_eq!(map.value(names::MOVEMENT_SPEED), f64::from(0.1_f32));
        assert_eq!(map.value(names::ATTACK_DAMAGE), 1.0);
    }

    #[test]
    fn modifier_ids_replace() {
        let mut map = AttributeMap::for_player();
        map.add_modifier(
            names::ARMOR,
            modifier("t:a", 2.0, Operation::AddValue),
            false,
        );
        map.add_modifier(
            names::ARMOR,
            modifier("t:b", 1.0, Operation::AddValue),
            false,
        );
        let _ = map.take_dirty();
        // The same modifier again changes nothing and dirties nothing.
        map.add_modifier(
            names::ARMOR,
            modifier("t:a", 2.0, Operation::AddValue),
            false,
        );
        assert!(map.take_dirty().is_empty());
        // Another amount for the id replaces it in place.
        map.add_modifier(
            names::ARMOR,
            modifier("t:a", 5.0, Operation::AddValue),
            false,
        );
        assert_eq!(map.take_dirty(), ["minecraft:armor"]);
        assert_eq!(map.value(names::ARMOR), 6.0);
        assert_eq!(ids(&map, names::ARMOR), ["t:a", "t:b"]);
        // Equipment's transient add removes and appends, always dirty.
        map.add_transient_modifiers(&[(
            names::ARMOR.to_owned(),
            modifier("t:a", 5.0, Operation::AddValue),
        )]);
        assert_eq!(map.take_dirty(), ["minecraft:armor"]);
        assert_eq!(ids(&map, names::ARMOR), ["t:b", "t:a"]);
        assert!(map.remove_modifier(names::ARMOR, "t:a"));
        assert!(!map.remove_modifier(names::ARMOR, "t:a"));
        assert_eq!(map.take_dirty(), ["minecraft:armor"]);
        assert_eq!(map.value(names::ARMOR), 1.0);
    }

    #[test]
    fn lazy_instances_and_dirty_sets() {
        let mut map = AttributeMap::for_player();
        assert!(map.instance(names::MOVEMENT_SPEED).is_none());
        // A removal that finds nothing still creates the instance, which is dirty.
        assert!(!map.remove_modifier(names::MOVEMENT_SPEED, "minecraft:sprinting"));
        map.touch(names::ENTITY_INTERACTION_RANGE);
        map.touch(names::BLOCK_INTERACTION_RANGE);
        map.touch(names::ATTACK_DAMAGE);
        // Registry order; attack damage is not syncable but is updated.
        assert_eq!(
            map.take_dirty(),
            [
                "minecraft:block_interaction_range",
                "minecraft:entity_interaction_range",
                "minecraft:movement_speed"
            ]
        );
        assert_eq!(map.take_changed().len(), 4);
        assert!(map.take_dirty().is_empty());
        // A base set to the same value is not a change.
        map.set_base(names::MOVEMENT_SPEED, f64::from(0.1_f32));
        assert!(map.take_dirty().is_empty());
        assert_eq!(map.syncable_instances().len(), 3);
        // The supplier decides which attributes exist (no follow range on players).
        assert!(!map.has_attribute("minecraft:follow_range"));
        map.touch("minecraft:follow_range");
        assert!(map.instance("minecraft:follow_range").is_none());
        assert!(map.has_attribute(names::MAX_HEALTH));
    }

    #[test]
    fn transient_vs_permanent_saved() {
        let mut map = AttributeMap::for_player();
        map.add_modifier(
            names::ARMOR,
            modifier("plank:kept", 2.0, Operation::AddValue),
            true,
        );
        map.add_modifier(
            names::ARMOR,
            modifier("minecraft:armor.chestplate", 8.0, Operation::AddValue),
            false,
        );
        assert_eq!(map.value(names::ARMOR), 10.0);
        let mut out = Compound::new();
        map.write_nbt(&mut out);
        let loaded = AttributeMap::from_nbt(&out);
        assert_eq!(loaded.value(names::ARMOR), 2.0);
        assert!(loaded.has_modifier(names::ARMOR, "plank:kept"));
        assert!(!loaded.has_modifier(names::ARMOR, "minecraft:armor.chestplate"));
    }

    #[test]
    fn nbt_attributes_round_trip() {
        let mut speed = Compound::new();
        speed.insert("id", "minecraft:movement_speed");
        speed.insert("base", 0.2_f64);
        let mut sprint = Compound::new();
        sprint.insert("id", "minecraft:sprinting");
        sprint.insert("amount", 0.5_f64);
        sprint.insert("operation", "add_multiplied_total");
        speed.insert("modifiers", Tag::List(vec![Tag::Compound(sprint)]));
        let mut range = Compound::new();
        range.insert("id", "minecraft:block_interaction_range");
        range.insert("base", 4.5_f64);
        let mut unknown = Compound::new();
        unknown.insert("id", "minecraft:not_an_attribute");
        unknown.insert("base", 1.0_f64);
        // Saved out of registry order.
        let mut nbt = Compound::new();
        nbt.insert(
            KEY,
            Tag::List(vec![
                Tag::Compound(speed),
                Tag::Compound(unknown),
                Tag::Compound(range),
            ]),
        );
        let mut map = AttributeMap::from_nbt(&nbt);
        assert!((map.value(names::MOVEMENT_SPEED) - 0.3).abs() < 1e-12);
        // Loaded instances are dirty (sent at the first sync).
        assert_eq!(
            map.take_dirty(),
            [
                "minecraft:block_interaction_range",
                "minecraft:movement_speed"
            ]
        );
        let mut out = Compound::new();
        map.write_nbt(&mut out);
        let list = out.list(KEY).unwrap();
        assert_eq!(list.len(), 2);
        // Written in the loaded order (Paper's hash order survives a round trip).
        let Tag::Compound(first) = &list[0] else {
            panic!("compound")
        };
        assert_eq!(first.string("id"), Some("minecraft:movement_speed"));
        let Tag::Compound(second) = &list[1] else {
            panic!("compound")
        };
        assert_eq!(
            second.string("id"),
            Some("minecraft:block_interaction_range")
        );
        assert!(second.get("modifiers").is_none());
        let reloaded = AttributeMap::from_nbt(&out);
        assert_eq!(reloaded.instances().count(), 2);
        assert_eq!(
            reloaded.modifier(names::MOVEMENT_SPEED, "minecraft:sprinting"),
            Some(&modifier(
                "minecraft:sprinting",
                0.5,
                Operation::AddMultipliedTotal
            ))
        );
        let mut again = Compound::new();
        reloaded.write_nbt(&mut again);
        assert_eq!(again, out);
        // An empty map still writes the key.
        let mut empty = Compound::new();
        AttributeMap::for_player().write_nbt(&mut empty);
        assert_eq!(empty.list(KEY).map(<[Tag]>::len), Some(0));
    }
    /// An attribute name the version does not know is dropped from a save and the known
    /// entries beside it load, in both versions.
    #[test]
    fn unknown_attribute_names_are_dropped_in_both_versions() {
        let entry =
            |id: &str, base: f64| Tag::Compound(Compound::new().with("id", id).with("base", base));
        let nbt = Compound::new().with(
            KEY,
            Tag::List(vec![
                entry("minecraft:not_an_attribute", 1.0),
                entry(names::MAX_HEALTH, 30.0),
            ]),
        );
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let map = AttributeMap::from_nbt(&nbt);
                assert_eq!(map.value(names::MAX_HEALTH), 30.0, "{version}");
                assert!(map.instance("minecraft:not_an_attribute").is_none());
            });
        }
    }

    /// A player file as Paper saved it (its instances in a hash order) is written back
    /// unchanged; an instance created afterwards is appended.
    #[test]
    fn paper_saved_list_round_trips_in_its_order() {
        let entry = |id: &str, base: f64| {
            let mut entry = Compound::new();
            entry.insert("base", base);
            entry.insert("id", id);
            Tag::Compound(entry)
        };
        let saved = vec![
            entry("minecraft:block_interaction_range", 4.5),
            entry("minecraft:movement_speed", f64::from(0.1_f32)),
            entry("minecraft:waypoint_transmit_range", 60_000_000.0),
            entry("minecraft:entity_interaction_range", 3.0),
            entry("minecraft:max_health", 20.0),
        ];
        let mut nbt = Compound::new();
        nbt.insert(KEY, Tag::List(saved.clone()));
        let mut map = AttributeMap::from_nbt(&nbt);
        let mut out = Compound::new();
        map.write_nbt(&mut out);
        assert_eq!(out.list(KEY), Some(saved.as_slice()));
        map.touch(names::ARMOR);
        let mut out = Compound::new();
        map.write_nbt(&mut out);
        let mut grown = saved;
        grown.push(entry(names::ARMOR, 0.0));
        assert_eq!(out.list(KEY), Some(grown.as_slice()));
    }

    /// Floating-point results depend on the order within a phase: storage order.
    #[test]
    fn each_phase_follows_storage_order() {
        let value = |base: f64, operation: Operation, amounts: &[f64]| {
            let mut instance = AttributeInstance::new(base);
            for (index, amount) in amounts.iter().enumerate() {
                let added = modifier(&format!("t:{index}"), *amount, operation);
                instance.modifiers.push((added, false));
            }
            instance.value(None)
        };
        let add = Operation::AddValue;
        assert_eq!(value(0.0, add, &[1e16, 1.0, -1e16]), 0.0);
        assert_eq!(value(0.0, add, &[1e16, -1e16, 1.0]), 1.0);
        let scale = Operation::AddMultipliedBase;
        assert_eq!(value(1.0, scale, &[1e16, 1.0, -1e16]), 0.0);
        assert_eq!(value(1.0, scale, &[1e16, -1e16, 1.0]), 1.0);
        let total = Operation::AddMultipliedTotal;
        assert_eq!(value(1e308, total, &[1.0, -0.5]), f64::INFINITY);
        assert_eq!(value(1e308, total, &[-0.5, 1.0]), 1e308);
    }

    #[test]
    fn removing_the_modifiers_of_an_item_creates_no_instance() {
        let mut map = AttributeMap::for_player();
        map.remove_modifiers(&[(
            names::ATTACK_DAMAGE.to_owned(),
            AttributeModifier::new(
                "minecraft:base_attack_damage".to_owned(),
                1.0,
                Operation::AddValue,
            ),
        )]);
        assert!(map.instance(names::ATTACK_DAMAGE).is_none());
    }
}
