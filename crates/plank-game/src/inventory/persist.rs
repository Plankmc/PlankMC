//! Reading and writing a player's items in player data (D19): `Inventory` (slots 0–35),
//! `EnderItems` (0–26) and `equipment`.
//!
//! Storage hands the stored entries over raw; this module decodes them with `plank-items`.
//! An entry that cannot be decoded becomes a locked slot that keeps the original compound
//! (with its `Slot` byte) and is written back unchanged in its slot; entries outside the
//! container are ignored like vanilla. The caller logs the locked count once per load.

use plank_items::slot::{decode_equipment, decode_slot_list, encode_equipment, encode_slot_list};
use plank_items::{Error, ItemSlot};
use plank_nbt::{Compound, Tag};

use super::ender::{ENDER_SIZE, EnderItems};
use super::player::{INVENTORY_SIZE, PlayerInventory};

/// The decoded items of a player.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LoadedItems {
    /// Inventory and equipment (the selected slot is set by the caller).
    pub inventory: PlayerInventory,
    /// Ender chest.
    pub ender: EnderItems,
    /// Number of entries kept locked (inventory, equipment and ender chest).
    pub locked: usize,
}

/// The encoded items of a player, ready for the save (`plank_ports::PlayerItems`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SavedItems {
    /// `Inventory` entries.
    pub inventory: Vec<Compound>,
    /// `EnderItems` entries.
    pub ender_items: Vec<Compound>,
    /// `equipment`, `None` when every slot is empty.
    pub equipment: Option<Compound>,
}

fn as_tags(entries: &[Compound]) -> Vec<Tag> {
    entries.iter().cloned().map(Tag::Compound).collect()
}

/// Decodes stored entries.
pub fn decode_items(
    inventory: &[Compound],
    ender_items: &[Compound],
    equipment: Option<&Compound>,
    selected: u8,
) -> LoadedItems {
    let (items, locked_items) = decode_slot_list(&as_tags(inventory), INVENTORY_SIZE);
    let (ender, locked_ender) = decode_slot_list(&as_tags(ender_items), ENDER_SIZE);
    let equipment = equipment.map_or_else(Default::default, decode_equipment);
    let locked_equipment = equipment.iter().filter(|s| s.is_locked()).count();
    LoadedItems {
        inventory: PlayerInventory::from_parts(items, equipment, selected),
        ender: EnderItems::from_slots(ender),
        locked: locked_items + locked_ender + locked_equipment,
    }
}

fn compounds(list: Vec<Tag>) -> Vec<Compound> {
    list.into_iter()
        .filter_map(|tag| match tag {
            Tag::Compound(compound) => Some(compound),
            _ => None,
        })
        .collect()
}

/// Encodes a player's items (locked entries verbatim).
pub fn encode_items(inventory: &PlayerInventory, ender: &EnderItems) -> Result<SavedItems, Error> {
    let items = encode_slot_list(inventory.items())?;
    let ender_items = encode_slot_list(ender.slots())?;
    let equipment = encode_equipment(inventory.equipment())?;
    Ok(SavedItems {
        inventory: compounds(items),
        ender_items: compounds(ender_items),
        equipment: (!equipment.is_empty()).then_some(equipment),
    })
}

/// Whether a slot list holds anything (used to skip empty saves in tests).
pub fn any_items(slots: &[ItemSlot]) -> bool {
    slots.iter().any(|slot| !slot.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_items::{ItemId, ItemStack};

    fn entry(slot: i8, id: &str, count: i32) -> Compound {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut c = Compound::new();
        c.insert("Slot", Tag::Byte(slot));
        c.insert("id", Tag::String(id.into()));
        c.insert("count", Tag::Int(count));
        c
    }

    #[test]
    fn locked_entries_round_trip_in_their_slot() {
        let mut bad = entry(4, "minecraft:stone", 3);
        let mut components = Compound::new();
        components.insert("minecraft:damage", Tag::String("not a number".into()));
        bad.insert("components", Tag::Compound(components));
        let stored = vec![
            entry(0, "minecraft:dirt", 5),
            bad.clone(),
            entry(50, "minecraft:dirt", 1),
        ];
        let mut equipment = Compound::new();
        equipment.insert(
            "head",
            Tag::Compound({
                let mut c = Compound::new();
                c.insert("id", Tag::String("minecraft:iron_helmet".into()));
                c.insert("count", Tag::Int(1));
                c
            }),
        );
        let loaded = decode_items(&stored, &[], Some(&equipment), 3);
        assert_eq!(loaded.locked, 1);
        assert!(loaded.inventory.is_locked(4));
        assert_eq!(loaded.inventory.selected(), 3);
        assert_eq!(
            loaded.inventory.stack(0).unwrap(),
            ItemStack::of(ItemId::from_name("minecraft:dirt").unwrap(), 5)
        );
        // The bare item is shown.
        assert_eq!(loaded.inventory.client_view(4).count(), 3);
        let saved = encode_items(&loaded.inventory, &loaded.ender).unwrap();
        assert_eq!(saved.inventory.len(), 2);
        assert_eq!(saved.inventory[1], bad);
        assert!(saved.ender_items.is_empty());
        assert!(saved.equipment.unwrap().compound("head").is_some());
    }

    /// A player inventory holding a 26.4-only item opened in 26.3 mode keeps the entry
    /// locked and writes it back unchanged; the client is shown nothing for it. A 26.4
    /// session decodes the stack.
    #[test]
    fn locked_player_items_follow_the_running_version() {
        let stored = vec![entry(0, "minecraft:ice_ball", 1)];
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            let loaded = decode_items(&stored, &[], None, 0);
            assert_eq!(loaded.locked, 1);
            assert!(loaded.inventory.is_locked(0));
            assert!(loaded.inventory.client_view(0).is_empty());
            let saved = encode_items(&loaded.inventory, &loaded.ender).unwrap();
            assert_eq!(saved.inventory, stored);
        });
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let loaded = decode_items(&stored, &[], None, 0);
            assert_eq!(loaded.locked, 0);
            assert_eq!(
                loaded.inventory.stack(0),
                Some(ItemStack::of(
                    ItemId::from_name("minecraft:ice_ball").unwrap(),
                    1
                ))
            );
        });
    }
}
