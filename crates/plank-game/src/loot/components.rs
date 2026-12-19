//! `BlockEntity.collectComponents`: the data components a block entity puts on the item it
//! drops (`copy_components` with `source: block_entity`, shulker boxes broken in creative).
//!
//! The block entity's leftover `components` compound comes first, then the implicit components
//! its type derives from its saved fields. The fields are type-specific, so they are read by
//! key: `CustomName` (`custom_name` on containers, banners, beacons, enchanting tables and
//! command blocks), `lock`, `Items` (`container` on containers, campfires, shelves and chiseled
//! bookshelves), `LootTable`/`LootTableSeed` (`container_loot`), `patterns`
//! (`banner_patterns`), `bees`, `sherds` and `item` (decorated pots), `profile`,
//! `note_block_sound` and `custom_name` (skulls). Values that do not decode are skipped.

use plank_items::components::container::ContainerContents;
use plank_items::ops::NbtOps;
use plank_items::slot::decode_slot_list;
use plank_items::{ComponentPatch, ComponentType, ComponentValue, ItemSlot, ItemStackTemplate};
use plank_nbt::{Compound, Tag};
use plank_world::BlockEntity;

/// The components of `entity`, in collection order (later entries override earlier ones).
pub fn block_entity_components(entity: &BlockEntity) -> Vec<(ComponentType, ComponentValue)> {
    let nbt = &entity.nbt;
    let mut out: Vec<(ComponentType, ComponentValue)> = Vec::new();
    let mut set = |ty: ComponentType, value: Option<ComponentValue>| {
        if let Some(value) = value {
            out.retain(|(t, _)| *t != ty);
            out.push((ty, value));
        }
    };
    if let Some(components) = nbt.get("components")
        && let Ok(patch) = ComponentPatch::decode(&NbtOps, components)
    {
        for (ty, value) in patch.added() {
            set(ty, Some(value.clone()));
        }
    }
    let decode = |ty: ComponentType, tag: &Tag| ComponentValue::decode(ty, &NbtOps, tag).ok();
    for (key, ty) in [
        ("CustomName", ComponentType::CUSTOM_NAME),
        ("custom_name", ComponentType::CUSTOM_NAME),
        ("lock", ComponentType::LOCK),
        ("patterns", ComponentType::BANNER_PATTERNS),
        ("bees", ComponentType::BEES),
        ("sherds", ComponentType::POT_DECORATIONS),
        ("profile", ComponentType::PROFILE),
        ("note_block_sound", ComponentType::NOTE_BLOCK_SOUND),
    ] {
        if let Some(tag) = nbt.get(key) {
            set(ty, decode(ty, tag));
        }
    }
    if let Some(items) = nbt.list("Items") {
        set(
            ComponentType::CONTAINER,
            Some(container_value(&slots_of(items))),
        );
    }
    if let Some(Tag::Compound(item)) = nbt.get("item") {
        set(
            ComponentType::CONTAINER,
            Some(container_value(&[ItemSlot::from_nbt(item)])),
        );
    }
    if let Some(table) = nbt.string("LootTable") {
        let loot = Compound::new()
            .with("loot_table", table)
            .with("seed", nbt.long("LootTableSeed").unwrap_or(0));
        set(
            ComponentType::CONTAINER_LOOT,
            decode(ComponentType::CONTAINER_LOOT, &Tag::Compound(loot)),
        );
    }
    out
}

/// The slots of a saved `Items` list, up to the highest slot used.
pub fn slots_of(items: &[Tag]) -> Vec<ItemSlot> {
    let size = items
        .iter()
        .filter_map(|entry| match entry {
            Tag::Compound(c) => c.byte("Slot"),
            _ => None,
        })
        .map(|slot| usize::from(slot.cast_unsigned()) + 1)
        .max()
        .unwrap_or(0);
    decode_slot_list(items, size).0
}

/// `ItemContainerContents.fromItems`: the slots up to the last filled one (locked stacks are
/// left out: they cannot become item components).
fn container_value(slots: &[ItemSlot]) -> ComponentValue {
    let mut items: Vec<Option<ItemStackTemplate>> = slots
        .iter()
        .map(|slot| {
            slot.stack().map(|stack| ItemStackTemplate {
                item: stack.item(),
                count: stack.count(),
                patch: stack.patch().clone(),
            })
        })
        .collect();
    while items.last().is_some_and(Option::is_none) {
        items.pop();
    }
    ComponentValue::Container(std::sync::Arc::new(ContainerContents { items }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_items::{ItemId, ItemStack};

    fn shulker_with_items() -> BlockEntity {
        plank_mojang::testing::install_registries().expect("official server jar");
        let kind =
            plank_items::registry::id_of("minecraft:block_entity_type", "minecraft:shulker_box")
                .unwrap();
        let mut entity = BlockEntity::new_at(kind, 0, 0, 0).unwrap();
        let stone = ItemStack::of(ItemId::from_name("minecraft:stone").unwrap(), 5)
            .to_nbt()
            .unwrap()
            .with("Slot", 3i8);
        entity
            .nbt
            .insert("Items", Tag::List(vec![Tag::Compound(stone)]));
        entity
            .nbt
            .insert("CustomName", Tag::String("Box".to_owned()));
        entity
    }

    #[test]
    fn container_and_name_come_from_the_saved_fields() {
        let components = block_entity_components(&shulker_with_items());
        let container = components
            .iter()
            .find(|(t, _)| *t == ComponentType::CONTAINER)
            .map(|(_, v)| v.clone())
            .unwrap();
        let ComponentValue::Container(contents) = container else {
            panic!("not a container");
        };
        assert_eq!(contents.items.len(), 4);
        assert_eq!(contents.items[3].as_ref().unwrap().count, 5);
        assert!(
            components
                .iter()
                .any(|(t, _)| *t == ComponentType::CUSTOM_NAME)
        );
    }
}
