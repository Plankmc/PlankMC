//! A mob's simple container (M11d design §3.6, SK-M): its slots, the lossless `Items`
//! list codec and the horse family's slot layout.
//!
//! The `Items` list is the one `ContainerHelper.saveAllItems` writes: an entry per
//! non-empty stack with a `Slot` byte and the stack's NBT. An entry that cannot be
//! decoded stays locked in its slot and is written back verbatim (M7 D19), exactly as the
//! block-entity containers do through [`ContainerContents`]. A mob with an inventory
//! writes the list even when it is empty (the horse's `saveAllItems` default); a caller
//! that must omit it passes `omit_when_empty`.
//!
//! Every committed change counts one `setChanged`, so a menu can ask
//! [`MobInventory::take_changes`] and resend only what changed.

use plank_items::{Error, ItemSlot};
use plank_nbt::Compound;

use crate::container::block_entity::{ContainerContents, write_items};
use crate::menu::Storage;

/// The saddle slot of a horse-family inventory (`AbstractMountInventoryMenu`).
pub const SADDLE_SLOT: usize = 0;
/// The body-armour slot.
pub const ARMOR_SLOT: usize = 1;
/// The first chest slot.
pub const CHEST_START: usize = 2;
/// The chest slots of a chested horse or a llama (three rows of five).
pub const CHEST_SLOTS: usize = 15;
/// The whole horse-family inventory: saddle, armour, then the chest.
pub const HORSE_SLOTS: usize = CHEST_START + CHEST_SLOTS;

/// A mob's container, saved under `Items`.
#[derive(Debug, Clone, PartialEq)]
pub struct MobInventory {
    contents: ContainerContents,
}

impl MobInventory {
    /// `size` empty slots.
    pub fn new(size: usize) -> Self {
        Self {
            contents: ContainerContents::empty(size),
        }
    }

    /// The horse family's inventory (saddle, armour, fifteen chest slots).
    pub fn horse() -> Self {
        Self::new(HORSE_SLOTS)
    }

    /// The `Items` list of `nbt` decoded into `size` slots, with the number of entries kept
    /// locked (the caller logs it once).
    pub fn decode(nbt: &Compound, size: usize) -> (Self, usize) {
        let (contents, locked) = ContainerContents::decode(nbt, size);
        (Self { contents }, locked)
    }

    /// Writes the `Items` key, in the source's form: every entry with a `Slot` byte, empty
    /// slots skipped.
    pub fn save(&self, out: &mut Compound, omit_when_empty: bool) -> Result<(), Error> {
        write_items(out, &self.contents, omit_when_empty)
    }

    /// The slots.
    pub fn slots(&self) -> &[ItemSlot] {
        self.contents.slots()
    }

    /// The stack in `slot` (empty when out of range).
    pub fn get(&self, slot: usize) -> &ItemSlot {
        self.contents.get(slot)
    }

    /// Sets `slot`, counting one `setChanged`.
    pub fn set(&mut self, slot: usize, stack: ItemSlot) {
        self.contents.set(slot, stack);
    }

    /// Whether every slot is empty.
    pub fn is_empty(&self) -> bool {
        self.contents.is_empty()
    }

    /// The `setChanged` calls since the last [`MobInventory::take_changes`].
    pub fn changes(&self) -> u32 {
        self.contents.changes()
    }

    /// Clears and returns the `setChanged` count (a menu resends what changed).
    pub fn take_changes(&mut self) -> u32 {
        self.contents.take_changes()
    }

    /// `containerChanged`: a menu is invalid once the mob replaced its inventory. The
    /// holder compares the inventory it opened with the one the mob has now.
    pub fn same_as(&self, opened: &Self) -> bool {
        std::ptr::eq(self, opened)
    }
}

impl Storage for MobInventory {
    fn size(&self) -> usize {
        self.contents.size()
    }

    fn get(&self, index: usize) -> &ItemSlot {
        self.contents.get(index)
    }

    fn set(&mut self, index: usize, slot: ItemSlot) {
        self.contents.set(index, slot);
    }

    fn set_in_place(&mut self, index: usize, slot: ItemSlot) {
        self.contents.set_in_place(index, slot);
    }

    fn set_changed(&mut self) {
        self.contents.set_changed();
    }

    fn remove_item(&mut self, index: usize, rest: ItemSlot) {
        self.contents.remove_item(index, rest);
    }
}

#[cfg(test)]
mod tests {
    use plank_items::ItemStack;
    use plank_nbt::Tag;

    use super::*;

    fn item(name: &str, count: i32) -> ItemSlot {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemSlot::Stack(ItemStack::of(
            plank_items::ItemId::from_name(name).unwrap(),
            count,
        ))
    }

    #[test]
    fn m11d_seam_mob_inventory_round_trips_items() {
        let mut inventory = MobInventory::horse();
        inventory.set(SADDLE_SLOT, item("minecraft:saddle", 1));
        inventory.set(CHEST_START + 4, item("minecraft:stone", 12));
        let mut nbt = Compound::new();
        inventory.save(&mut nbt, false).unwrap();
        let list = nbt.list("Items").expect("the Items list");
        assert_eq!(list.len(), 2, "empty slots are skipped");
        let (loaded, locked) = MobInventory::decode(&nbt, HORSE_SLOTS);
        assert_eq!(locked, 0);
        assert_eq!(loaded.slots(), inventory.slots());
    }

    #[test]
    fn m11d_seam_mob_inventory_writes_an_empty_list_for_a_horse() {
        let inventory = MobInventory::horse();
        let mut nbt = Compound::new();
        inventory.save(&mut nbt, false).unwrap();
        assert_eq!(nbt.get("Items"), Some(&Tag::List(Vec::new())));
        let mut omitted = Compound::new();
        inventory.save(&mut omitted, true).unwrap();
        assert_eq!(omitted.get("Items"), None);
    }

    #[test]
    fn m11d_seam_mob_inventory_keeps_a_malformed_entry_locked() {
        let mut entry = Compound::new();
        entry.insert("Slot", Tag::Byte(3));
        entry.insert("id", Tag::String("minecraft:not_an_item".to_owned()));
        entry.insert("count", Tag::Int(2));
        let nbt = Compound::new().with("Items", Tag::List(vec![Tag::Compound(entry.clone())]));
        let (loaded, locked) = MobInventory::decode(&nbt, HORSE_SLOTS);
        assert_eq!(locked, 1);
        assert!(matches!(loaded.get(3), ItemSlot::Locked(_)));
        let mut saved = Compound::new();
        loaded.save(&mut saved, false).unwrap();
        assert_eq!(
            saved.list("Items").map(<[Tag]>::to_vec),
            Some(vec![Tag::Compound(entry)]),
            "the entry is written back verbatim"
        );
    }

    #[test]
    fn m11d_seam_mob_inventory_counts_changes() {
        let mut inventory = MobInventory::horse();
        assert_eq!(inventory.take_changes(), 0);
        inventory.set(SADDLE_SLOT, item("minecraft:saddle", 1));
        inventory.set(ARMOR_SLOT, item("minecraft:diamond_horse_armor", 1));
        assert_eq!(inventory.changes(), 2);
        assert_eq!(inventory.take_changes(), 2);
        assert_eq!(inventory.changes(), 0);
    }

    #[test]
    fn m11d_seam_mob_inventory_horse_layout() {
        assert_eq!((SADDLE_SLOT, ARMOR_SLOT, CHEST_START), (0, 1, 2));
        assert_eq!(HORSE_SLOTS, 17);
        assert_eq!(MobInventory::horse().size(), HORSE_SLOTS);
    }
}
