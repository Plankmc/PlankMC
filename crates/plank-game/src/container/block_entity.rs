//! Container block entity contents (`Items`), names, locks and pending loot tables.
//!
//! Plank keeps block entities as their saved compound (`plank_world::BlockEntity`). A container
//! that is opened gets a decoded view, [`ContainerContents`]: its `Items` list decoded with
//! `plank-items` into one [`ItemSlot`] per slot. Entries that cannot be decoded stay locked in
//! their slot and are written back verbatim (D19). When the contents change, only the `Items`
//! key of the compound is rewritten ([`write_items`]); every other key (`CustomName`, `lock`,
//! unknown keys) is left as loaded.
//!
//! The format is the one `ContainerHelper.saveAllItems` writes: a list of stacks with a `Slot`
//! byte, empty slots skipped. Chests, barrels, dispensers, droppers and hoppers write the list
//! even when it is empty; shulker boxes omit it then. Block breaking (`loot::drops`) reads the
//! same list with the same codec, so what a menu wrote is what a broken container drops.

use plank_items::components::text::decode_component;
use plank_items::ops::NbtOps;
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

/// The decoded slots of a container block entity.
#[derive(Debug, Clone, PartialEq)]
pub struct ContainerContents {
    slots: Vec<ItemSlot>,
    changed: bool,
}

impl ContainerContents {
    /// `size` empty slots.
    pub fn empty(size: usize) -> Self {
        Self {
            slots: vec![ItemSlot::Empty; size],
            changed: false,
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
                changed: false,
            },
            locked,
        )
    }

    /// The slots.
    pub fn slots(&self) -> &[ItemSlot] {
        &self.slots
    }

    /// Whether `Container.setChanged` was called since the last
    /// [`ContainerContents::take_changed`].
    pub const fn is_changed(&self) -> bool {
        self.changed
    }

    /// Clears and returns the changed flag.
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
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
        }
    }

    fn set_changed(&mut self) {
        self.changed = true;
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

    fn set_changed(&mut self) {
        // `CompoundContainer.setChanged` marks both halves.
        self.first.set_changed();
        self.second.set_changed();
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
        _ => false,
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
        let Some(ty) = ComponentType::from_name(name) else {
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
        ItemStack::of(ItemId::from_name(id).unwrap(), count)
    }

    #[test]
    fn items_round_trip_keeps_other_keys_and_locked_entries() {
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
        assert!(contents.take_changed());
        write_items(&mut nbt, &contents, false).unwrap();
        let list = nbt.list(ITEMS).unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!(list[2], bad);
        assert_eq!(nbt.int("Unknown"), Some(7));
        let (again, _) = ContainerContents::decode(&nbt, 27);
        assert_eq!(again.slots(), contents.slots());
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
        assert!(first.is_changed() && second.is_changed());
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
        let unsupported =
            Compound::new().with(LOCK, Compound::new().with("predicates", Compound::new()));
        assert!(!lock_allows(&unsupported, &key, false));
    }

    #[test]
    fn custom_name_decodes() {
        let nbt = Compound::new().with(CUSTOM_NAME, "Loot");
        assert_eq!(custom_name(&nbt), Some(TextComponent::text("Loot")));
        assert_eq!(custom_name(&Compound::new()), None);
    }
}
