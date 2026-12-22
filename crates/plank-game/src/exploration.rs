//! The exploration-map seam (v1.0 gap M3): the `exploration_map` loot function and the map
//! trades need to search for a structure and make a map of it, which only the level (the app)
//! can do. This crate defines the request and the sink; the app implements the sink with the
//! world generator and its map store.
//!
//! Vanilla's `ExplorationMapFunction` runs on a loot context with an `ORIGIN` (the container's
//! centre for chest loot, the merchant's position for a trade): it claims the structure at the
//! origin when `skip_existing_chunks`, searches the nearest structure of `destination` within
//! `search_radius` chunks, creates a map centred on it with `zoom` (tracking position and
//! unlimited tracking), paints its biome preview and adds the `+` target decoration of
//! `decoration`. When nothing is found the stack is unchanged, and the trade data's following
//! `filtered` modifier then discards the offer.

use plank_items::ItemStack;
use plank_types::BlockPos;

/// The parameters of one `exploration_map` function, decoded from the loot or trade data.
#[derive(Debug, Clone, Copy)]
pub struct ExplorationMapRequest<'a> {
    /// `destination`: the structure ids of the holder set (a tag's members, in registry
    /// order).
    pub structures: &'a [&'a str],
    /// `decoration`: the map decoration type's registry id (`minecraft:woodland_mansion` when
    /// the data names none).
    pub decoration: &'a str,
    /// `zoom`: the map scale, 2 by default.
    pub zoom: i8,
    /// `search_radius`, in chunks: 50 by default.
    pub search_radius: i32,
    /// `skip_existing_chunks`: claim the structure at the origin first, and the found one.
    pub skip_existing_chunks: bool,
    /// `ORIGIN`, the loot context's position: the container's centre or the merchant.
    pub origin: BlockPos,
}

/// What an `exploration_map` function needs from the level: the structure search and the map
/// it creates. The app implements it over the world generator and the server-wide map store; a
/// level without maps uses [`NoExplorationMaps`]. The seam also answers the map-store
/// questions crafting needs (a filled map's scale for map extending, and crafted-map
/// post-processing), which vanilla reads from the level or applies on the crafted stack.
///
/// The loot engine holds its world shared while it applies functions, so an implementation
/// reached through a world changes its map state behind interior mutability (the game thread
/// is single-threaded).
pub trait ExplorationMaps: std::fmt::Debug {
    /// Vanilla's `ExplorationMapFunction.run`: replaces `stack` with a filled map of the
    /// nearest structure of `request` (a no-op on an empty stack) and adds its decoration.
    /// Returns whether a map was made: `false` leaves `stack` unchanged.
    fn make_map(&self, stack: &mut ItemStack, request: &ExplorationMapRequest<'_>) -> bool;

    /// The scale of map `id`'s saved data (`ServerLevel.getMapData`), when the level knows
    /// it: the crafter's map-extending match reads it, like vanilla's recipe `matches`
    /// reading the level's map data. `None` when there is no such map.
    fn map_scale(&self, id: crate::map::MapId) -> Option<i8> {
        let _ = id;
        None
    }

    /// `ItemStack.onCraftedBySystem` for a crafted map result: applies and clears its
    /// `map_post_processing` component (`LOCK` or `SCALE`) against the level's map store,
    /// giving the stack its new map id. A result without the component is left alone.
    fn crafted_map_post_process(&self, _stack: &mut ItemStack) {}
}

/// A level without structure locating or maps: `exploration_map` changes nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoExplorationMaps;

impl ExplorationMaps for NoExplorationMaps {
    fn make_map(&self, _stack: &mut ItemStack, _request: &ExplorationMapRequest<'_>) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The null sink keeps the stack as it was.
    #[test]
    fn no_maps_changes_nothing() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut stack = ItemStack::of(
            plank_items::ItemId::from_name("minecraft:filled_map").unwrap(),
            1,
        );
        let before = stack.clone();
        let request = ExplorationMapRequest {
            structures: &["minecraft:woodland_mansion"],
            decoration: "minecraft:mansion",
            zoom: 2,
            search_radius: 50,
            skip_existing_chunks: true,
            origin: BlockPos::new(0, 64, 0),
        };
        assert!(!NoExplorationMaps.make_map(&mut stack, &request));
        assert_eq!(stack, before);
    }
}
