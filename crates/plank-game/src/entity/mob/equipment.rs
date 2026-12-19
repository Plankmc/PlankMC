//! A mob's equipment and drop chances (M11a design §3.1, MB), with their codecs: `equipment`
//! (`EntityEquipment.CODEC`: a slot-name map of the non-empty slots) and `drop_chances`
//! (`DropChances.CODEC`: a slot-name map of the chances that are not the default 0.085).
//! Both maps are written in `EquipmentSlot` declaration order; Paper writes them in hash
//! order, so suites compare them as sets.

use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_nbt::{Compound, Tag};

/// The default drop chance of an equipment slot (`Mob.DEFAULT_EQUIPMENT_DROP_CHANCE`).
pub const DEFAULT_DROP_CHANCE: f32 = 0.085;

/// A drop chance above this is "preserved": the slot always drops, undamaged
/// (`setGuaranteedDrop` sets 2.0).
pub const PRESERVED_DROP_CHANCE: f32 = 1.0;

/// `detectEquipmentUpdates`' attribute part for `entity` (ZS): every slot whose stack differs
/// from the one applied last takes the old stack's item modifiers off and puts the new
/// one's on (a broken stack gives none), so worn armour reaches the attributes (and their
/// pairing and sync) like vanilla's first tick after an equip. A `minecraft:scale` change
/// refreshes the box at once (`LivingEntity.onAttributeUpdated`); `true` when it did.
pub fn apply_attribute_changes(entity: &mut crate::entity::Entity) -> bool {
    apply_attribute_changes_with(entity).0
}

/// [`apply_attribute_changes`] with the changed slots (`collectEquipmentChanges`' first
/// loop) returned as `(slot, new stack)` pairs, for the tick's location activation: the
/// old stack's active location-based effects are stopped here (their modifiers leave,
/// `stopLocationBasedEffects`), and the caller runs the new stacks' location effects.
pub fn apply_attribute_changes_with(
    entity: &mut crate::entity::Entity,
) -> (bool, Vec<(EquipmentSlot, ItemStack)>) {
    let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
        return (false, Vec::new());
    };
    let type_id = entity.base.type_id;
    let before = mob
        .living
        .attributes
        .value(crate::attribute::definitions::names::SCALE);
    let mut changed = Vec::new();
    for (index, current) in mob.mob.equipment.0.iter().enumerate() {
        let applied = &mut mob.mob.applied_equipment.0[index];
        if current == applied {
            continue;
        }
        let slot = SLOT_ORDER[index];
        if !applied.is_empty() {
            let stopped = crate::enchant::location::stop_location_based_effects(
                slot,
                applied,
                &mut mob.mob.location,
            );
            for outcome in stopped {
                if let crate::enchant::location::EnchantOutcome::RemoveModifier {
                    attribute,
                    modifier,
                } = outcome
                {
                    mob.living
                        .attributes
                        .remove_modifier(&attribute, &modifier.id);
                }
            }
        }
        crate::attribute::equipment::apply_change(
            &mut mob.living.attributes,
            slot,
            applied,
            current,
        );
        *applied = current.clone();
        changed.push((slot, current.clone()));
    }
    let scale = mob
        .living
        .attributes
        .value(crate::attribute::definitions::names::SCALE);
    if scale.to_bits() == before.to_bits() {
        return (false, changed);
    }
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla narrows the attribute value to a float"
    )]
    let (width, height) = super::box_dimensions_at(mob, type_id, scale as f32);
    entity.base.width = width;
    entity.base.height = height;
    (true, changed)
}

/// `EquipmentSlot` in declaration order (the index of [`Equipment`]).
const SLOT_ORDER: [EquipmentSlot; 8] = [
    EquipmentSlot::Mainhand,
    EquipmentSlot::Offhand,
    EquipmentSlot::Feet,
    EquipmentSlot::Legs,
    EquipmentSlot::Chest,
    EquipmentSlot::Head,
    EquipmentSlot::Body,
    EquipmentSlot::Saddle,
];

/// The eight equipment slots of a mob, in `EquipmentSlot` declaration order.
#[derive(Debug, Clone, PartialEq)]
pub struct Equipment(pub [ItemStack; 8]);

impl Default for Equipment {
    fn default() -> Self {
        Self(std::array::from_fn(|_| ItemStack::EMPTY))
    }
}

impl Equipment {
    /// The stack in `slot`.
    pub fn get(&self, slot: EquipmentSlot) -> &ItemStack {
        &self.0[slot as usize]
    }

    /// Replaces the stack in `slot`, returning the old one.
    pub fn set(&mut self, slot: EquipmentSlot, stack: ItemStack) -> ItemStack {
        std::mem::replace(&mut self.0[slot as usize], stack)
    }

    /// Whether every slot is empty (`EntityEquipment.isEmpty`).
    pub fn is_empty(&self) -> bool {
        self.0.iter().all(ItemStack::is_empty)
    }

    /// Reads `equipment`: each known slot name with a stack that decodes; anything else is
    /// skipped (`setAll` of a fresh equipment: absent slots are empty).
    pub fn from_nbt(nbt: &Compound) -> Self {
        let mut equipment = Self::default();
        let Some(map) = nbt.compound("equipment") else {
            return equipment;
        };
        for slot in EquipmentSlot::ALL {
            if let Some(stack) = map
                .compound(slot.name())
                .and_then(|stored| ItemStack::from_nbt(stored).ok())
            {
                equipment.set(*slot, stack);
            }
        }
        equipment
    }

    /// Writes `equipment` when a slot holds something; a stack that does not encode is left
    /// out.
    pub fn write_nbt(&self, out: &mut Compound) {
        if self.is_empty() {
            return;
        }
        let mut map = Compound::new();
        for slot in EquipmentSlot::ALL {
            let stack = self.get(*slot);
            if stack.is_empty() {
                continue;
            }
            if let Ok(encoded) = stack.to_nbt() {
                map.insert(slot.name(), encoded);
            }
        }
        out.insert("equipment", map);
    }
}

/// The drop chance of each equipment slot, in `EquipmentSlot` declaration order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DropChances(pub [f32; 8]);

impl Default for DropChances {
    fn default() -> Self {
        Self([DEFAULT_DROP_CHANCE; 8])
    }
}

impl DropChances {
    /// The chance of `slot`.
    pub fn get(&self, slot: EquipmentSlot) -> f32 {
        self.0[slot as usize]
    }

    /// Sets the chance of `slot` (`setDropChance`).
    pub fn set(&mut self, slot: EquipmentSlot, chance: f32) {
        self.0[slot as usize] = chance;
    }

    /// `isPreserved`: the chance is above 1.
    pub fn is_preserved(&self, slot: EquipmentSlot) -> bool {
        self.get(slot) > PRESERVED_DROP_CHANCE
    }

    /// Reads `drop_chances` (absent slots keep the default; a negative chance is refused by
    /// vanilla's codec, so the whole map is then ignored).
    pub fn from_nbt(nbt: &Compound) -> Self {
        let mut chances = Self::default();
        let Some(map) = nbt.compound("drop_chances") else {
            return chances;
        };
        let mut read = Self::default();
        for slot in EquipmentSlot::ALL {
            if let Some(chance) = map.float(slot.name()) {
                if chance < 0.0 {
                    return chances;
                }
                read.set(*slot, chance);
            }
        }
        chances = read;
        chances
    }

    /// Writes `drop_chances` unless every chance is the default.
    #[allow(clippy::float_cmp, reason = "vanilla compares with the exact default")]
    pub fn write_nbt(&self, out: &mut Compound) {
        if *self == Self::default() {
            return;
        }
        let mut map = Compound::new();
        for slot in EquipmentSlot::ALL {
            let chance = self.get(*slot);
            if chance != DEFAULT_DROP_CHANCE {
                map.insert(slot.name(), Tag::Float(chance));
            }
        }
        out.insert("drop_chances", map);
    }
}
