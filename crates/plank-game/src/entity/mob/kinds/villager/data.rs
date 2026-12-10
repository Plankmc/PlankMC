//! The villager's data records (M11e VC).
//!
//! [`VillagerData`] is `VillagerData.CODEC` (`type`, `profession`, `level`), shared with the
//! zombie villager. [`VillagerInventory`] is `InventoryCarrier`'s `Inventory` list.

use plank_nbt::{Compound, Tag};

/// The villager type registry.
pub(crate) const TYPES: &str = "minecraft:villager_type";
/// The villager profession registry.
pub(crate) const PROFESSIONS: &str = "minecraft:villager_profession";

/// `VillagerData`: indices into the `minecraft:villager_type` and
/// `minecraft:villager_profession` registries, and the level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VillagerData {
    /// The type.
    pub villager_type: u32,
    /// The profession.
    pub profession: u32,
    /// The level.
    pub level: i32,
}

impl Default for VillagerData {
    /// `Villager.createDefaultVillagerData`: plains, none, level 1.
    fn default() -> Self {
        Self {
            villager_type: registry_id(TYPES, "minecraft:plains"),
            profession: registry_id(PROFESSIONS, "minecraft:none"),
            level: 1,
        }
    }
}

/// The registry id of `name`, 0 when the registry or the entry is missing.
pub(crate) fn registry_id(registry: &str, name: &str) -> u32 {
    plank_data::registry::static_registry(registry)
        .and_then(|r| r.id_of(name))
        .unwrap_or(0)
}

/// The registry name of `id`, `minecraft:none` when unknown.
pub(crate) fn registry_name(registry: &str, id: u32) -> &'static str {
    plank_data::registry::static_registry(registry)
        .and_then(|r| r.entry(id))
        .unwrap_or("minecraft:none")
}

/// The registry id of `name`, or `fallback` when the registry or the entry is missing.
pub(crate) fn registry_id_or(registry: &str, name: &str, fallback: u32) -> u32 {
    plank_data::registry::static_registry(registry)
        .and_then(|r| r.id_of(name))
        .unwrap_or(fallback)
}

impl VillagerData {
    /// `VillagerData.CODEC`'s read (missing fields keep the defaults).
    pub(crate) fn read(nbt: &Compound) -> Self {
        let mut data = Self::default();
        if let Some(name) = nbt.string("type") {
            data.villager_type = registry_id_or(TYPES, name, data.villager_type);
        }
        if let Some(name) = nbt.string("profession") {
            data.profession = registry_id_or(PROFESSIONS, name, data.profession);
        }
        if let Some(level) = nbt.int("level") {
            data.level = level;
        }
        data
    }

    /// `VillagerData.CODEC`'s write.
    pub(crate) fn write(self) -> Compound {
        let mut out = Compound::new();
        out.insert("level", self.level);
        out.insert(
            "profession",
            Tag::String(registry_name(PROFESSIONS, self.profession).to_owned()),
        );
        out.insert(
            "type",
            Tag::String(registry_name(TYPES, self.villager_type).to_owned()),
        );
        out
    }

    /// The `VILLAGER_DATA` serializer's wire form: the type, the profession and the level as
    /// `VarInt`s.
    pub(crate) fn encode(self) -> Vec<u8> {
        let id = |value: u32| usize::try_from(value).unwrap_or(0);
        let mut out = super::super::cow::varint(id(self.villager_type));
        out.extend(super::super::cow::varint(id(self.profession)));
        out.extend(super::super::cow::varint(
            usize::try_from(self.level).unwrap_or(0),
        ));
        out
    }
}

/// `InventoryCarrier`'s container: `Inventory` is the list of non-empty item stack compounds,
/// without slot indices, in slot order (26.3 `SimpleContainer.storeAsItemList`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VillagerInventory {
    items: Vec<Tag>,
}

impl VillagerInventory {
    /// The container size of a villager or a wandering trader (`new SimpleContainer(8)`).
    pub const SLOTS: usize = 8;

    /// `readInventoryFromTag`.
    pub fn load(&mut self, nbt: &Compound) {
        self.items = nbt.list("Inventory").map_or_else(Vec::new, <[Tag]>::to_vec);
    }

    /// `writeInventoryToTag`: the list is written even when empty.
    pub fn save(&self, out: &mut Compound) {
        out.insert("Inventory", Tag::List(self.items.clone()));
    }

    /// The stored stacks, in slot order.
    pub fn items(&self) -> &[Tag] {
        &self.items
    }

    /// The number of stored stacks.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether the container holds nothing.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}
