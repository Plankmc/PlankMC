//! Per-item facts: the hot values of the default components (from the generator's component
//! reports) and the item ↔ block links of Plank's data probe (ADR 0013).
//!
//! Items are identified by their `minecraft:item` registry (network) id. Blocks are identified by
//! their index in [`crate::blocks::BLOCKS`] (their `minecraft:block` registry id).

use crate::registry::{Registry, static_registry};

/// What the server needs about an item in hot paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemInfo {
    /// Default `minecraft:max_stack_size` (1–99).
    pub max_stack_size: u8,
    /// Default `minecraft:max_damage` (0 when the item is not damageable).
    pub max_damage: u32,
    /// The block a block item places (`BlockItem.getBlock()`).
    pub block: Option<u16>,
    /// The item left in the crafting grid when this item is used up (`bucket` for
    /// `water_bucket`, ...).
    pub crafting_remainder: Option<u16>,
    /// Whether the item may be stored inside container items (false for shulker boxes).
    pub fits_inside_container_items: bool,
}

/// Every item, in registry (network id) order.
pub fn items() -> &'static [ItemInfo] {
    generated::ITEMS
}

/// The facts of item `id`.
pub fn item(id: u16) -> Option<&'static ItemInfo> {
    generated::ITEMS.get(usize::from(id))
}

/// The `minecraft:item` registry.
pub fn registry() -> Option<&'static Registry> {
    static_registry("minecraft:item")
}

/// The id of the item named `name`, e.g. `minecraft:stone`.
pub fn item_id(name: &str) -> Option<u16> {
    u16::try_from(registry()?.id_of(name)?).ok()
}

/// The name of item `id`.
pub fn item_name(id: u16) -> Option<&'static str> {
    registry()?.entry(u32::from(id))
}

/// The item of block `block` (`Block.asItem()`; 0, air, when the block has no item).
pub fn block_item(block: usize) -> Option<u16> {
    crate::physics::block(block).map(|b| b.item)
}

/// The clone (pick block) item of block `block`'s default state (0, air, for none).
pub fn clone_item(block: usize) -> Option<u16> {
    crate::physics::block(block).map(|b| b.clone_item)
}

#[rustfmt::skip]
#[allow(clippy::unreadable_literal, clippy::excessive_precision)]
#[path = "generated/items.rs"]
mod generated;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::{BLOCKS, block_index, default_state};

    fn id(name: &str) -> u16 {
        item_id(name).unwrap()
    }

    fn block_named(name: &str) -> usize {
        block_index(default_state(name).unwrap()).unwrap()
    }

    #[test]
    fn table_covers_the_registry() {
        assert_eq!(items().len(), registry().unwrap().len());
        assert_eq!(item_name(0), Some("minecraft:air"));
    }

    #[test]
    fn stack_sizes_and_damage() {
        assert_eq!(item(id("minecraft:stone")).unwrap().max_stack_size, 64);
        assert_eq!(
            item(id("minecraft:ender_pearl")).unwrap().max_stack_size,
            16
        );
        let pickaxe = item(id("minecraft:diamond_pickaxe")).unwrap();
        assert_eq!((pickaxe.max_stack_size, pickaxe.max_damage), (1, 1561));
        assert_eq!(item(id("minecraft:stone")).unwrap().max_damage, 0);
    }

    #[test]
    fn block_items() {
        let stone = block_named("minecraft:stone");
        assert_eq!(
            item(id("minecraft:stone")).unwrap().block,
            Some(u16::try_from(stone).unwrap())
        );
        assert_eq!(block_item(stone), Some(id("minecraft:stone")));
        // `redstone` places `redstone_wire`, whose item is `redstone`.
        let wire = block_named("minecraft:redstone_wire");
        assert_eq!(
            item(id("minecraft:redstone")).unwrap().block,
            Some(u16::try_from(wire).unwrap())
        );
        assert_eq!(block_item(wire), Some(id("minecraft:redstone")));
        // A wall sign has no item of its own: the standing sign's item places both.
        assert_eq!(
            clone_item(block_named("minecraft:oak_wall_sign")),
            Some(id("minecraft:oak_sign"))
        );
        assert_eq!(item(id("minecraft:stick")).unwrap().block, None);
    }

    #[test]
    fn block_item_links_are_consistent() {
        // Every block item's block maps back to that item, except the standing/wall pairs and
        // other items whose block reports a different item.
        let mut mismatches = Vec::new();
        for (item_id, info) in items().iter().enumerate() {
            if let Some(block) = info.block {
                let back = block_item(usize::from(block)).unwrap();
                if usize::from(back) != item_id {
                    mismatches.push((
                        item_name(u16::try_from(item_id).unwrap()),
                        BLOCKS[usize::from(block)].name,
                    ));
                }
            }
        }
        assert!(mismatches.is_empty(), "{mismatches:?}");
    }

    #[test]
    fn remainders_and_container_fit() {
        assert_eq!(
            item(id("minecraft:water_bucket"))
                .unwrap()
                .crafting_remainder,
            Some(id("minecraft:bucket"))
        );
        assert_eq!(
            item(id("minecraft:honey_bottle"))
                .unwrap()
                .crafting_remainder,
            Some(id("minecraft:glass_bottle"))
        );
        assert_eq!(
            item(id("minecraft:stone")).unwrap().crafting_remainder,
            None
        );
        assert!(
            !item(id("minecraft:shulker_box"))
                .unwrap()
                .fits_inside_container_items
        );
        assert!(
            item(id("minecraft:chest"))
                .unwrap()
                .fits_inside_container_items
        );
    }
}
