//! Container block entity contents (`Items`), names, locks and pending loot tables.
//!
//! Plank keeps block entities as their saved compound (`plank_world::BlockEntity`). The live
//! block-entity store ([`crate::block_entity`], M9 design D15) decodes a container's `Items`
//! list with `plank-items` into [`ContainerContents`], one [`ItemSlot`] per slot. Entries that
//! cannot be decoded stay locked in their slot and are written back verbatim (M7 D19). Every
//! committed change rewrites only the `Items` key of the compound ([`write_items`]); every
//! other key (`CustomName`, `lock`, unknown keys) is left as loaded.
//!
//! The format is the one `ContainerHelper.saveAllItems` writes: a list of stacks with a `Slot`
//! byte, empty slots skipped. Chests, barrels, dispensers, droppers, hoppers and crafters write
//! the list even when it is empty; shulker boxes omit it then. Block breaking (`loot::drops`)
//! reads the same list with the same codec, so what a menu wrote is what a broken container
//! drops.
//!
//! [`ContainerContents`] counts vanilla's `setChanged` calls ([`ContainerContents::changes`]):
//! the store replays one comparator update per call when it commits (D15). Writing a slot
//! through [`Storage::set`] counts as one, like `BaseContainerBlockEntity.setItem`, and so does
//! a removal through [`Storage::remove_item`], like `BaseContainerBlockEntity.removeItem`
//! (hoppers override both without it: [`ContainerContents::without_set_counts`]);
//! [`Storage::set_changed`] counts as one more.

use plank_items::codec::Codec;
use plank_items::components::text::decode_component;
use plank_items::ops::NbtOps;
use plank_items::registry::{Holder, HolderSet};
use plank_items::slot::{decode_slot_list, encode_slot_list};
use plank_items::{ComponentType, ComponentValue, Error, ItemId, ItemSlot, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::TextComponent;

use crate::menu::Storage;

/// The key of the contents.
pub const ITEMS: &str = "Items";
/// The key of a pending loot table (D23).
pub const LOOT_TABLE: &str = "LootTable";
/// The key of the custom name.
pub const CUSTOM_NAME: &str = "CustomName";
/// The key of the lock predicate.
pub const LOCK: &str = "lock";

/// The decoded slots of a container block entity, with its uncommitted `setChanged` count.
#[derive(Debug, Clone, PartialEq)]
pub struct ContainerContents {
    slots: Vec<ItemSlot>,
    changes: u32,
    set_counts: bool,
}

impl ContainerContents {
    /// `size` empty slots.
    pub fn empty(size: usize) -> Self {
        Self {
            slots: vec![ItemSlot::Empty; size],
            changes: 0,
            set_counts: true,
        }
    }

    /// The `Items` list of `nbt` decoded into `size` slots, with the number of entries kept
    /// locked (the caller logs it once). Entries outside the container are ignored, like
    /// vanilla.
    pub fn decode(nbt: &Compound, size: usize) -> (Self, usize) {
        let (slots, locked) = nbt.list(ITEMS).map_or_else(
            || (vec![ItemSlot::Empty; size], 0),
            |list| decode_slot_list(list, size),
        );
        (
            Self {
                slots,
                changes: 0,
                set_counts: true,
            },
            locked,
        )
    }

    /// The same contents, but [`Storage::set`] and [`Storage::remove_item`] do not count as a
    /// `setChanged` (hoppers: `HopperBlockEntity.setItem` and `removeItem` skip it).
    #[must_use]
    pub const fn without_set_counts(mut self) -> Self {
        self.set_counts = false;
        self
    }

    /// The slots.
    pub fn slots(&self) -> &[ItemSlot] {
        &self.slots
    }

    /// Whether `Container.setChanged` was called since the last
    /// [`ContainerContents::take_changes`].
    pub const fn is_changed(&self) -> bool {
        self.changes > 0
    }

    /// The number of `setChanged` calls since the last [`ContainerContents::take_changes`].
    pub const fn changes(&self) -> u32 {
        self.changes
    }

    /// Clears and returns the `setChanged` count.
    pub fn take_changes(&mut self) -> u32 {
        std::mem::take(&mut self.changes)
    }

    /// Whether every slot is empty.
    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(ItemSlot::is_empty)
    }
}

impl Storage for ContainerContents {
    fn size(&self) -> usize {
        self.slots.len()
    }

    fn get(&self, index: usize) -> &ItemSlot {
        self.slots.as_slice().get(index).unwrap_or(&ItemSlot::Empty)
    }

    fn set(&mut self, index: usize, slot: ItemSlot) {
        if let Some(target) = self.slots.get_mut(index) {
            *target = slot;
            if self.set_counts {
                self.changes = self.changes.saturating_add(1);
            }
        }
    }

    fn set_in_place(&mut self, index: usize, slot: ItemSlot) {
        if let Some(target) = self.slots.get_mut(index) {
            *target = slot;
        }
    }

    fn set_changed(&mut self) {
        self.changes = self.changes.saturating_add(1);
    }

    fn remove_item(&mut self, index: usize, rest: ItemSlot) {
        if let Some(target) = self.slots.get_mut(index) {
            *target = rest;
            if self.set_counts {
                self.changes = self.changes.saturating_add(1);
            }
        }
    }
}

/// A double chest (`CompoundContainer`): the first half's slots, then the second's. The first
/// half is the `right` chest.
#[derive(Debug)]
pub struct DoubleStorage<'a> {
    /// Slots 0–26.
    pub first: &'a mut ContainerContents,
    /// Slots 27–53.
    pub second: &'a mut ContainerContents,
}

impl Storage for DoubleStorage<'_> {
    fn size(&self) -> usize {
        self.first.size() + self.second.size()
    }

    fn get(&self, index: usize) -> &ItemSlot {
        let split = self.first.size();
        if index < split {
            self.first.get(index)
        } else {
            self.second.get(index - split)
        }
    }

    fn set(&mut self, index: usize, slot: ItemSlot) {
        let split = self.first.size();
        if index < split {
            self.first.set(index, slot);
        } else {
            self.second.set(index - split, slot);
        }
    }

    fn set_in_place(&mut self, index: usize, slot: ItemSlot) {
        let split = self.first.size();
        if index < split {
            self.first.set_in_place(index, slot);
        } else {
            self.second.set_in_place(index - split, slot);
        }
    }

    fn set_changed(&mut self) {
        // `CompoundContainer.setChanged` marks both halves.
        self.first.set_changed();
        self.second.set_changed();
    }

    fn remove_item(&mut self, index: usize, rest: ItemSlot) {
        // `CompoundContainer.removeItem` is the half's own removal.
        let split = self.first.size();
        if index < split {
            self.first.remove_item(index, rest);
        } else {
            self.second.remove_item(index - split, rest);
        }
    }
}

/// The `Items` value written for `slots`: `None` when the key must be absent (an empty
/// shulker box, `omit_when_empty`).
pub fn items_tag(slots: &[ItemSlot], omit_when_empty: bool) -> Result<Option<Tag>, Error> {
    let list = encode_slot_list(slots)?;
    if list.is_empty() && omit_when_empty {
        return Ok(None);
    }
    Ok(Some(Tag::List(list)))
}

/// Rewrites the `Items` key of a block entity compound (the only key the contents own).
///
/// A pending `LootTable` does not stop it: vanilla's `trySaveLootTable` returns true and skips
/// the items, but Paper's lootable data (`RandomizableContainerBlockEntity.lootableData`) makes
/// it return false, so Paper saves the (empty) `Items` next to the `LootTable`.
pub fn write_items(
    nbt: &mut Compound,
    contents: &ContainerContents,
    omit_when_empty: bool,
) -> Result<(), Error> {
    match items_tag(contents.slots(), omit_when_empty)? {
        Some(tag) => {
            nbt.insert(ITEMS, tag);
        }
        None => {
            nbt.remove(ITEMS);
        }
    }
    Ok(())
}

/// Whether the container still waits for its loot table to be rolled (D23: such containers
/// are not opened).
pub fn has_loot_table(nbt: &Compound) -> bool {
    nbt.contains_key(LOOT_TABLE)
}

/// The `CustomName` of the block entity, when it decodes (vanilla's `parseCustomNameSafe`
/// ignores names that do not).
pub fn custom_name(nbt: &Compound) -> Option<TextComponent> {
    let tag = nbt.get(CUSTOM_NAME)?;
    decode_component(&NbtOps, tag, 0).ok()
}

/// `LockCode.canUnlock`: spectators always pass; otherwise the main-hand stack must match the
/// `lock` item predicate. No `lock` key means no lock.
///
/// The predicate is evaluated for the fields of vanilla's `ItemPredicate` that need nothing
/// but the stack: `items` (an id, a `#tag` or a list of ids), `count` (an exact value or a
/// `min`/`max` range) and `components` (exact component values). A predicate using anything
/// else (`predicates`, unknown keys) never matches, so such a container stays locked.
pub fn lock_allows(nbt: &Compound, main_hand: &ItemStack, spectator: bool) -> bool {
    if spectator {
        return true;
    }
    match nbt.get(LOCK) {
        None => true,
        Some(Tag::Compound(predicate)) => item_predicate_matches(predicate, main_hand),
        Some(_) => false,
    }
}

fn item_predicate_matches(predicate: &Compound, stack: &ItemStack) -> bool {
    predicate.iter().all(|(key, value)| match key {
        "items" => items_match(value, stack),
        "count" => count_matches(value, stack.count()),
        "components" => match value {
            Tag::Compound(components) => components_match(components, stack),
            _ => false,
        },
        "predicates" => match value {
            Tag::Compound(predicates) => partial_predicates_match(predicates, stack),
            _ => false,
        },
        _ => false,
    })
}

/// A range of ints (`MinMaxBounds.Ints`): absent bounds are unbounded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct IntRange {
    min: Option<i32>,
    max: Option<i32>,
}

impl IntRange {
    const ANY: Self = Self {
        min: None,
        max: None,
    };

    fn matches(self, value: i32) -> bool {
        self.min.is_none_or(|min| value >= min) && self.max.is_none_or(|max| value <= max)
    }

    /// A bare int is exact; a compound may give `min` and `max`.
    fn decode(value: &Tag) -> Option<Self> {
        match value {
            Tag::Int(exact) => Some(Self {
                min: Some(*exact),
                max: Some(*exact),
            }),
            Tag::Compound(range) => Some(Self {
                min: range.int("min"),
                max: range.int("max"),
            }),
            _ => None,
        }
    }
}

/// `NbtUtils.compareNbt(expected, actual, partialListMatches)`: compounds match key by key
/// (extra actual keys allowed), lists when every expected element matches some actual one,
/// other tags by equality.
fn nbt_compare(expected: &Tag, actual: &Tag, partial_list: bool) -> bool {
    match (expected, actual) {
        (Tag::Compound(expected), Tag::Compound(actual)) => expected.iter().all(|(key, tag)| {
            actual
                .get(key)
                .is_some_and(|other| nbt_compare(tag, other, partial_list))
        }),
        (Tag::List(expected), Tag::List(actual)) if partial_list => {
            if expected.is_empty() {
                return actual.is_empty();
            }
            expected.iter().all(|tag| {
                actual
                    .iter()
                    .any(|value| nbt_compare(tag, value, partial_list))
            })
        }
        _ => expected == actual,
    }
}

/// Whether registry entry `id` is in `set`, a direct list or a tag of `registry`.
fn holder_set_has<R: plank_items::registry::RegistryKind>(
    set: &HolderSet<R>,
    id: u32,
    registry: &str,
) -> bool {
    match set {
        HolderSet::Direct(_) => set.contains_direct(id),
        HolderSet::Tag(tag) => plank_data::tags::registry_tag(registry, tag.as_str())
            .is_some_and(|tag| tag.contains(id)),
    }
}

/// The registry id of a holder, when it names one.
fn holder_id<R: plank_items::registry::RegistryKind, D>(holder: &Holder<R, D>) -> Option<u32> {
    match holder {
        Holder::Reference(reference) => Some(reference.id()),
        Holder::Direct(_) => None,
    }
}

/// One `EnchantmentPredicate`: a holder set of enchantments and a level range.
#[derive(Debug, Clone, PartialEq)]
struct EnchantmentEntry {
    enchantments: Option<HolderSet<plank_items::registry::Enchantments>>,
    levels: IntRange,
}

impl EnchantmentEntry {
    /// `EnchantmentPredicate.containedIn(ItemEnchantments)`.
    fn contained_in(
        &self,
        levels: &std::collections::BTreeMap<
            plank_items::registry::Ref<plank_items::registry::Enchantments>,
            i32,
        >,
    ) -> bool {
        if let Some(set) = &self.enchantments {
            return levels.iter().any(|(enchantment, level)| {
                *level > 0
                    && holder_set_has(set, enchantment.id(), "minecraft:enchantment")
                    && (self.levels == IntRange::ANY || self.levels.matches(*level))
            });
        }
        if self.levels != IntRange::ANY {
            return levels.values().any(|level| self.levels.matches(*level));
        }
        !levels.is_empty()
    }
}

/// One partial item sub-predicate (`DataComponentPredicate`) of a lock.
#[derive(Debug, Clone, PartialEq)]
enum PartialPredicate {
    /// `custom_data`: the stack's data contains this tag (`NbtPredicate`).
    CustomData(Tag),
    /// `damage`: ranges over the remaining durability and the damage.
    Damage {
        durability: IntRange,
        damage: IntRange,
    },
    /// `enchantments` / `stored_enchantments`.
    Enchantments {
        stored: bool,
        entries: Vec<EnchantmentEntry>,
    },
    /// `trim`: the material and pattern holder sets.
    Trim {
        material: Option<HolderSet<plank_items::registry::TrimMaterials>>,
        pattern: Option<HolderSet<plank_items::registry::TrimPatterns>>,
    },
    /// `potion_contents`: the potion holder set (the effects predicate is not modelled).
    Potion(Option<HolderSet<plank_items::registry::Potions>>),
    /// `jukebox_playable`: the song holder set.
    Jukebox(Option<HolderSet<plank_items::registry::JukeboxSongs>>),
    /// `villager/variant`: the villager type holder set.
    VillagerVariant(HolderSet<plank_items::registry::VillagerTypes>),
}

impl PartialPredicate {
    /// The predicate of `name` with `value`, `None` for a type not modelled (it matches
    /// nothing, as an unknown predicate does in vanilla's dispatch map).
    fn decode(name: &str, value: &Tag) -> Option<Self> {
        let map = |value: &Tag| match value {
            Tag::Compound(compound) => Some(compound.clone()),
            _ => None,
        };
        match name {
            "minecraft:custom_data" => Some(Self::CustomData(value.clone())),
            "minecraft:damage" => {
                let compound = map(value)?;
                Some(Self::Damage {
                    durability: compound
                        .get("durability")
                        .and_then(IntRange::decode)
                        .unwrap_or(IntRange::ANY),
                    damage: compound
                        .get("damage")
                        .and_then(IntRange::decode)
                        .unwrap_or(IntRange::ANY),
                })
            }
            "minecraft:enchantments" | "minecraft:stored_enchantments" => {
                let Tag::List(entries) = value else {
                    return None;
                };
                let mut out = Vec::with_capacity(entries.len());
                for entry in entries {
                    let Tag::Compound(entry) = entry else {
                        return None;
                    };
                    let enchantments = match entry.get("enchantments") {
                        Some(tag) => Some(HolderSet::decode(&NbtOps, tag).ok()?),
                        None => None,
                    };
                    out.push(EnchantmentEntry {
                        enchantments,
                        levels: entry
                            .get("levels")
                            .and_then(IntRange::decode)
                            .unwrap_or(IntRange::ANY),
                    });
                }
                Some(Self::Enchantments {
                    stored: name == "minecraft:stored_enchantments",
                    entries: out,
                })
            }
            "minecraft:trim" => {
                let compound = map(value)?;
                Some(Self::Trim {
                    material: compound
                        .get("material")
                        .map(|tag| HolderSet::decode(&NbtOps, tag))
                        .transpose()
                        .ok()?,
                    pattern: compound
                        .get("pattern")
                        .map(|tag| HolderSet::decode(&NbtOps, tag))
                        .transpose()
                        .ok()?,
                })
            }
            "minecraft:potion_contents" => {
                let compound = map(value)?;
                Some(Self::Potion(
                    compound
                        .get("potions")
                        .map(|tag| HolderSet::decode(&NbtOps, tag))
                        .transpose()
                        .ok()?,
                ))
            }
            "minecraft:jukebox_playable" => {
                let compound = map(value)?;
                Some(Self::Jukebox(
                    compound
                        .get("song")
                        .map(|tag| HolderSet::decode(&NbtOps, tag))
                        .transpose()
                        .ok()?,
                ))
            }
            "minecraft:villager/variant" => Some(Self::VillagerVariant(
                HolderSet::decode(&NbtOps, value).ok()?,
            )),
            _ => None,
        }
    }

    /// Whether `stack` satisfies the predicate.
    fn matches(&self, stack: &ItemStack) -> bool {
        match self {
            Self::CustomData(expected) => {
                let actual = match stack.get(ComponentType::CUSTOM_DATA) {
                    Some(ComponentValue::Nbt(data)) => Tag::Compound(data.0.clone()),
                    _ => Tag::Compound(Compound::new()),
                };
                nbt_compare(expected, &actual, true)
            }
            Self::Damage { durability, damage } => {
                let Some(ComponentValue::Int(damage_value)) = stack.get(ComponentType::DAMAGE)
                else {
                    return false;
                };
                let max = match stack.get(ComponentType::MAX_DAMAGE) {
                    Some(ComponentValue::Int(max)) => *max,
                    _ => 0,
                };
                durability.matches(max - damage_value) && damage.matches(*damage_value)
            }
            Self::Enchantments { stored, entries } => {
                let ty = if *stored {
                    ComponentType::STORED_ENCHANTMENTS
                } else {
                    ComponentType::ENCHANTMENTS
                };
                let empty = std::collections::BTreeMap::new();
                let levels = match stack.get(ty) {
                    Some(ComponentValue::Enchantments(enchantments)) => &enchantments.levels,
                    _ => &empty,
                };
                entries.iter().all(|entry| entry.contained_in(levels))
            }
            Self::Trim { material, pattern } => {
                let Some(ComponentValue::Trim(trim)) = stack.get(ComponentType::TRIM) else {
                    return false;
                };
                let material_ok = material.as_ref().is_none_or(|set| {
                    holder_id(&trim.material)
                        .is_some_and(|id| holder_set_has(set, id, "minecraft:trim_material"))
                });
                let pattern_ok = pattern.as_ref().is_none_or(|set| {
                    holder_id(&trim.pattern)
                        .is_some_and(|id| holder_set_has(set, id, "minecraft:trim_pattern"))
                });
                material_ok && pattern_ok
            }
            Self::Potion(potions) => {
                let Some(ComponentValue::PotionContents(contents)) =
                    stack.get(ComponentType::POTION_CONTENTS)
                else {
                    return false;
                };
                let Some(set) = potions else {
                    return true;
                };
                contents
                    .potion
                    .as_ref()
                    .is_some_and(|potion| holder_set_has(set, potion.id(), "minecraft:potion"))
            }
            Self::Jukebox(songs) => {
                let Some(ComponentValue::Ref(song)) = stack.get(ComponentType::JUKEBOX_PLAYABLE)
                else {
                    return false;
                };
                songs
                    .as_ref()
                    .is_none_or(|set| holder_set_has(set, *song, "minecraft:jukebox_song"))
            }
            Self::VillagerVariant(types) => match stack.get(ComponentType::VILLAGER_VARIANT) {
                Some(ComponentValue::Ref(kind)) => {
                    holder_set_has(types, *kind, "minecraft:villager_type")
                }
                _ => false,
            },
        }
    }
}

/// `DataComponentMatchers.test`'s partial half: every named predicate must match; an empty
/// map matches everything.
fn partial_predicates_match(predicates: &Compound, stack: &ItemStack) -> bool {
    predicates.iter().all(|(name, value)| {
        PartialPredicate::decode(name, value).is_some_and(|predicate| predicate.matches(stack))
    })
}

fn items_match(value: &Tag, stack: &ItemStack) -> bool {
    if stack.is_empty() {
        return false;
    }
    let id = stack.item();
    let one = |entry: &str| {
        if let Some(tag) = entry.strip_prefix('#') {
            let name = if tag.contains(':') {
                tag.to_owned()
            } else {
                format!("minecraft:{tag}")
            };
            plank_data::tags::registry_tag("minecraft:item", &name)
                .is_some_and(|t| t.contains(u32::from(id.raw())))
        } else {
            ItemId::from_name(entry) == Some(id)
        }
    };
    match value {
        Tag::String(entry) => one(entry),
        Tag::List(entries) => entries
            .iter()
            .any(|entry| matches!(entry, Tag::String(name) if one(name))),
        _ => false,
    }
}

fn count_matches(value: &Tag, count: i32) -> bool {
    match value {
        Tag::Int(exact) => count == *exact,
        Tag::Compound(range) => {
            range.int("min").is_none_or(|min| count >= min)
                && range.int("max").is_none_or(|max| count <= max)
        }
        _ => false,
    }
}

fn components_match(components: &Compound, stack: &ItemStack) -> bool {
    components.iter().all(|(name, expected)| {
        let Some(ty) = ComponentType::from_name_in_version(name) else {
            return false;
        };
        let Ok(expected) = ComponentValue::decode(ty, &NbtOps, expected) else {
            return false;
        };
        stack.get(ty) == Some(&expected)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(slot: i8, id: &str, count: i32) -> Tag {
        Tag::Compound(
            Compound::new()
                .with("Slot", Tag::Byte(slot))
                .with("id", id)
                .with("count", count),
        )
    }

    fn stack(id: &str, count: i32) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemStack::of(ItemId::from_name(id).unwrap(), count)
    }

    #[test]
    fn items_round_trip_keeps_other_keys_and_locked_entries() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let bad = Tag::Compound(
            Compound::new()
                .with("Slot", Tag::Byte(3))
                .with("id", "minecraft:stone")
                .with("count", 1)
                .with(
                    "components",
                    Compound::new().with("minecraft:damage", "not a number"),
                ),
        );
        let mut nbt = Compound::new()
            .with("id", "minecraft:chest")
            .with("Unknown", 7)
            .with(
                ITEMS,
                Tag::List(vec![entry(0, "minecraft:dirt", 5), bad.clone()]),
            );
        let (mut contents, locked) = ContainerContents::decode(&nbt, 27);
        assert_eq!(locked, 1);
        assert!(contents.get(3).is_locked());
        contents.set(1, ItemSlot::from_stack(stack("minecraft:diamond", 2)));
        contents.set_changed();
        // `setItem` and `setChanged` each count once.
        assert_eq!(contents.take_changes(), 2);
        assert!(!contents.is_changed());
        write_items(&mut nbt, &contents, false).unwrap();
        let list = nbt.list(ITEMS).unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!(list[2], bad);
        assert_eq!(nbt.int("Unknown"), Some(7));
        let (again, _) = ContainerContents::decode(&nbt, 27);
        assert_eq!(again.slots(), contents.slots());
    }

    #[test]
    fn container_items_follow_the_running_version() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let ice_ball = entry(0, "minecraft:ice_ball", 1);
        let new_component = Tag::Compound(
            Compound::new()
                .with("Slot", Tag::Byte(1))
                .with("id", "minecraft:stone")
                .with("count", 1)
                .with(
                    "components",
                    Compound::new().with("minecraft:dispense_behavior", "minecraft:brush"),
                ),
        );
        let nbt = Compound::new().with(ITEMS, Tag::List(vec![ice_ball, new_component]));
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            let (contents, locked) = ContainerContents::decode(&nbt, 27);
            assert_eq!(locked, 2);
            let slots = contents.slots();
            assert!(slots[0].is_locked());
            assert!(slots[0].client_view().is_empty());
            assert!(slots[1].is_locked());
        });
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let (contents, locked) = ContainerContents::decode(&nbt, 27);
            assert_eq!(locked, 0);
            let slots = contents.slots();
            assert_eq!(
                slots[0].stack().map(|s| s.item().name()),
                Some("minecraft:ice_ball")
            );
            assert!(
                slots[1]
                    .stack()
                    .is_some_and(|s| s.has(ComponentType::DISPENSE_BEHAVIOR))
            );
        });
    }

    #[test]
    fn empty_items_written_for_chests_and_omitted_for_shulker_boxes() {
        let contents = ContainerContents::empty(27);
        let mut chest = Compound::new();
        write_items(&mut chest, &contents, false).unwrap();
        assert_eq!(chest.list(ITEMS), Some(&[][..]));
        let mut shulker = Compound::new().with(ITEMS, Tag::List(vec![]));
        write_items(&mut shulker, &contents, true).unwrap();
        assert!(!shulker.contains_key(ITEMS));
    }

    /// Paper saves `Items` next to a pending `LootTable` (its lootable data makes
    /// `trySaveLootTable` return false), where vanilla leaves `Items` out.
    #[test]
    fn items_are_saved_next_to_a_pending_loot_table_as_paper_does() {
        let contents = ContainerContents::empty(27);
        let mut chest = Compound::new().with(LOOT_TABLE, "minecraft:chests/simple_dungeon");
        write_items(&mut chest, &contents, false).unwrap();
        assert_eq!(chest.list(ITEMS), Some(&[][..]));
        assert!(chest.contains_key(LOOT_TABLE));
    }

    #[test]
    fn double_storage_maps_halves() {
        let mut first = ContainerContents::empty(27);
        let mut second = ContainerContents::empty(27);
        {
            let mut double = DoubleStorage {
                first: &mut first,
                second: &mut second,
            };
            assert_eq!(double.size(), 54);
            double.set(0, ItemSlot::from_stack(stack("minecraft:dirt", 1)));
            double.set(27, ItemSlot::from_stack(stack("minecraft:stone", 1)));
            double.set_changed();
        }
        assert!(!first.get(0).is_empty());
        assert!(!second.get(0).is_empty());
        // Each half counts its own `setItem`, then both count the compound's `setChanged`.
        assert_eq!((first.changes(), second.changes()), (2, 2));
    }

    #[test]
    fn hoppers_do_not_count_set_item() {
        let mut hopper = ContainerContents::empty(5).without_set_counts();
        hopper.set(0, ItemSlot::from_stack(stack("minecraft:dirt", 1)));
        assert!(!hopper.is_changed());
        hopper.set_changed();
        assert_eq!(hopper.take_changes(), 1);
        // `HopperBlockEntity.removeItem` skips it too.
        hopper.remove_item(0, ItemSlot::Empty);
        assert!(hopper.get(0).is_empty());
        assert!(!hopper.is_changed());
    }

    #[test]
    fn a_removal_counts_once_on_the_slot_half() {
        // `BaseContainerBlockEntity.removeItem`: the stack shrinks in place, one `setChanged`.
        let mut chest = ContainerContents::empty(27);
        chest.set(4, ItemSlot::from_stack(stack("minecraft:dirt", 5)));
        chest.take_changes();
        chest.remove_item(4, ItemSlot::from_stack(stack("minecraft:dirt", 2)));
        assert_eq!(chest.get(4).stack().map(ItemStack::count), Some(2));
        assert_eq!(chest.take_changes(), 1);
        // `CompoundContainer.removeItem` is the half's own.
        let mut first = ContainerContents::empty(27);
        let mut second = ContainerContents::empty(27);
        {
            let mut double = DoubleStorage {
                first: &mut first,
                second: &mut second,
            };
            double.set(30, ItemSlot::from_stack(stack("minecraft:dirt", 1)));
            double.remove_item(30, ItemSlot::Empty);
            assert!(double.get(30).is_empty());
        }
        assert_eq!((first.changes(), second.changes()), (0, 2));
    }

    #[test]
    fn lock_predicate() {
        let none = Compound::new();
        assert!(lock_allows(&none, &ItemStack::EMPTY, false));
        let by_item = Compound::new().with(LOCK, Compound::new().with("items", "minecraft:stick"));
        assert!(lock_allows(&by_item, &stack("minecraft:stick", 1), false));
        assert!(!lock_allows(&by_item, &stack("minecraft:dirt", 1), false));
        assert!(!lock_allows(&by_item, &ItemStack::EMPTY, false));
        assert!(lock_allows(&by_item, &ItemStack::EMPTY, true));
        let by_name = Compound::new().with(
            LOCK,
            Compound::new().with(
                "components",
                Compound::new().with("minecraft:custom_name", "Key"),
            ),
        );
        let mut key = stack("minecraft:stick", 1);
        assert!(!lock_allows(&by_name, &key, false));
        key.set(
            ComponentType::CUSTOM_NAME,
            ComponentValue::decode(
                ComponentType::CUSTOM_NAME,
                &NbtOps,
                &Tag::String("Key".into()),
            )
            .unwrap(),
        );
        assert!(lock_allows(&by_name, &key, false));
        // An empty partial map matches everything (`DataComponentMatchers.ANY`).
        let empty = Compound::new().with(LOCK, Compound::new().with("predicates", Compound::new()));
        assert!(lock_allows(&empty, &key, false));
        // A type not modelled matches nothing.
        let unsupported = Compound::new().with(
            LOCK,
            Compound::new().with(
                "predicates",
                Compound::new().with("minecraft:fireworks", Compound::new()),
            ),
        );
        assert!(!lock_allows(&unsupported, &key, false));
    }

    /// A partial `custom_data` predicate opens the container for a key whose data contains
    /// the expected entries (extra fields allowed, lists matched element-wise).
    #[test]
    fn lock_partial_custom_data() {
        let lock = Compound::new().with(
            LOCK,
            Compound::new().with(
                "predicates",
                Compound::new().with(
                    "minecraft:custom_data",
                    Compound::new()
                        .with("quest", "open")
                        .with("tags", Tag::List(vec![Tag::String("a".into())])),
                ),
            ),
        );
        let mut key = stack("minecraft:stick", 1);
        assert!(!lock_allows(&lock, &key, false));
        key.set(
            ComponentType::CUSTOM_DATA,
            ComponentValue::decode(
                ComponentType::CUSTOM_DATA,
                &NbtOps,
                &Tag::Compound(Compound::new().with("quest", "open").with("other", 3).with(
                    "tags",
                    Tag::List(vec![Tag::String("b".into()), Tag::String("a".into())]),
                )),
            )
            .unwrap(),
        );
        assert!(lock_allows(&lock, &key, false));
        // A different value keeps it locked.
        let other = Compound::new().with(
            LOCK,
            Compound::new().with(
                "predicates",
                Compound::new().with(
                    "minecraft:custom_data",
                    Compound::new().with("quest", "closed"),
                ),
            ),
        );
        assert!(!lock_allows(&other, &key, false));
    }

    /// A partial `damage` predicate reads the remaining durability and the damage.
    #[test]
    fn lock_partial_damage() {
        let lock = |durability: Tag| {
            Compound::new().with(
                LOCK,
                Compound::new().with(
                    "predicates",
                    Compound::new().with(
                        "minecraft:damage",
                        Compound::new().with("durability", durability),
                    ),
                ),
            )
        };
        let mut sword = stack("minecraft:diamond_sword", 1);
        sword.set(ComponentType::DAMAGE, ComponentValue::Int(10));
        let max = match sword.get(ComponentType::MAX_DAMAGE) {
            Some(ComponentValue::Int(max)) => *max,
            _ => panic!("no max damage"),
        };
        assert!(lock_allows(&lock(Tag::Int(max - 10)), &sword, false));
        assert!(!lock_allows(&lock(Tag::Int(max - 9)), &sword, false));
        assert!(lock_allows(
            &lock(Tag::Compound(
                Compound::new().with("min", max - 10).with("max", max - 10)
            )),
            &sword,
            false
        ));
    }

    #[test]
    fn custom_name_decodes() {
        let nbt = Compound::new().with(CUSTOM_NAME, "Loot");
        assert_eq!(custom_name(&nbt), Some(TextComponent::text("Loot")));
        assert_eq!(custom_name(&Compound::new()), None);
    }
}
