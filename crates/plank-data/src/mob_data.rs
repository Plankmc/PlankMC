//! Mob data from Plank's data probe (M11a): the mob category constants, the spawn placement
//! type and heightmap of every entity type `SpawnPlacements` registers, and the ambient, hurt
//! and death sound events of the living types the probe can build.
//!
//! Default attributes live on [`EntityType::attributes`](crate::entities::EntityType) and
//! entity loot tables in `plank-game` (`LOOT_ENTITIES_JSON`).

use crate::entities::{MobCategory, entity_type};

/// The constants of one mob category (`MobCategory`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CategoryData {
    /// The category.
    pub category: MobCategory,
    /// Vanilla's cap per chunk (`getMaxInstancesPerChunk`); negative for `Misc` (no cap).
    pub max_per_chunk: i32,
    /// Friendly categories spawn without regard to the monster rules (`isFriendly`).
    pub friendly: bool,
    /// Persistent categories never despawn on their own (`isPersistent`).
    pub persistent: bool,
    /// Distance from every player beyond which a mob despawns at once (`getDespawnDistance`).
    pub despawn_distance: u32,
    /// Distance within which a mob never despawns (`getNoDespawnDistance`).
    pub no_despawn_distance: u32,
}

/// Where a mob may spawn (`SpawnPlacementTypes`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs, reason = "vanilla's placement type names")]
pub enum SpawnPlacementType {
    NoRestrictions,
    InWater,
    InLava,
    OnGround,
}

/// A heightmap (`Heightmap.Types`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs, reason = "vanilla's heightmap names")]
pub enum Heightmap {
    WorldSurfaceWg,
    WorldSurface,
    OceanFloorWg,
    OceanFloor,
    MotionBlocking,
    MotionBlockingNoLeaves,
}

/// The `SpawnPlacements` registration of an entity type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpawnPlacement {
    /// Entity type registry id.
    pub entity_type: u16,
    /// The placement type.
    pub placement: SpawnPlacementType,
    /// The heightmap natural spawning uses to pick the surface.
    pub heightmap: Heightmap,
}

/// The sound events of a living type (`None`: the type makes no such sound).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MobSounds {
    /// Entity type registry id.
    pub entity_type: u16,
    /// `getAmbientSound` (always `None` for non-mobs).
    pub ambient: Option<&'static str>,
    /// `getHurtSound` for a generic damage source.
    pub hurt: Option<&'static str>,
    /// `getDeathSound`.
    pub death: Option<&'static str>,
}

#[rustfmt::skip]
#[allow(clippy::unreadable_literal, clippy::excessive_precision)]
#[path = "generated/mob_data.rs"]
mod tables;

pub use tables::{CATEGORIES, MOB_SOUNDS, SPAWN_PLACEMENTS};

/// The unregistered default: no restrictions (vanilla's `getPlacementType` fallback).
pub const DEFAULT_PLACEMENT: SpawnPlacementType = SpawnPlacementType::NoRestrictions;

/// The unregistered default heightmap (vanilla's `getHeightmapType` fallback).
pub const DEFAULT_HEIGHTMAP: Heightmap = Heightmap::MotionBlockingNoLeaves;

/// The constants of `category`; `None` for [`MobCategory::Unset`].
pub fn category_data(category: MobCategory) -> Option<&'static CategoryData> {
    CATEGORIES.iter().find(|c| c.category == category)
}

/// The constants of the category of entity type `id`.
pub fn category_data_of(id: u16) -> Option<&'static CategoryData> {
    category_data(entity_type(id)?.category)
}

/// The registration of entity type `id`, `None` when `SpawnPlacements` does not register it.
pub fn spawn_placement(id: u16) -> Option<&'static SpawnPlacement> {
    SPAWN_PLACEMENTS
        .binary_search_by_key(&id, |p| p.entity_type)
        .ok()
        .map(|i| &SPAWN_PLACEMENTS[i])
}

/// The placement type of entity type `id` (vanilla's `getPlacementType`).
pub fn placement_type(id: u16) -> SpawnPlacementType {
    spawn_placement(id).map_or(DEFAULT_PLACEMENT, |p| p.placement)
}

/// The heightmap of entity type `id` (vanilla's `getHeightmapType`).
pub fn heightmap_type(id: u16) -> Heightmap {
    spawn_placement(id).map_or(DEFAULT_HEIGHTMAP, |p| p.heightmap)
}

/// The probed sounds of entity type `id`, `None` for types that could not be built or are not
/// living.
pub fn mob_sounds(id: u16) -> Option<&'static MobSounds> {
    MOB_SOUNDS
        .binary_search_by_key(&id, |s| s.entity_type)
        .ok()
        .map(|i| &MOB_SOUNDS[i])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entities::{ENTITY_TYPES, entity_type_id};
    use crate::registry::static_registry;

    fn id(name: &str) -> u16 {
        entity_type_id(name).unwrap()
    }

    #[test]
    fn categories_match_vanilla() {
        let monster = category_data(MobCategory::Monster).unwrap();
        assert_eq!(monster.max_per_chunk, 70);
        assert!(!monster.friendly && !monster.persistent);
        assert_eq!(
            (monster.despawn_distance, monster.no_despawn_distance),
            (128, 32)
        );
        let creature = category_data(MobCategory::Creature).unwrap();
        assert_eq!(creature.max_per_chunk, 10);
        assert!(creature.friendly && creature.persistent);
        let max = |c| category_data(c).unwrap().max_per_chunk;
        assert_eq!(max(MobCategory::Ambient), 15);
        assert_eq!(max(MobCategory::Axolotls), 5);
        assert_eq!(max(MobCategory::WaterAmbient), 20);
        assert_eq!(max(MobCategory::Misc), -1);
        let water_ambient = category_data(MobCategory::WaterAmbient).unwrap();
        assert_eq!(water_ambient.despawn_distance, 64);
        assert!(category_data(MobCategory::Unset).is_none());
        assert_eq!(CATEGORIES.len(), 8);
        assert_eq!(category_data_of(id("minecraft:zombie")), Some(monster));
    }

    #[test]
    fn spawn_placements_are_consistent() {
        assert!(
            SPAWN_PLACEMENTS
                .windows(2)
                .all(|w| w[0].entity_type < w[1].entity_type)
        );
        for p in SPAWN_PLACEMENTS {
            let t = &ENTITY_TYPES[usize::from(p.entity_type)];
            assert!(t.is_living(), "{}", t.name);
        }
        assert_eq!(
            placement_type(id("minecraft:zombie")),
            SpawnPlacementType::OnGround
        );
        assert_eq!(
            placement_type(id("minecraft:cod")),
            SpawnPlacementType::InWater
        );
        assert_eq!(
            placement_type(id("minecraft:strider")),
            SpawnPlacementType::InLava
        );
        assert_eq!(
            placement_type(id("minecraft:item")),
            SpawnPlacementType::NoRestrictions
        );
        assert_eq!(heightmap_type(id("minecraft:item")), DEFAULT_HEIGHTMAP);
        assert_eq!(
            heightmap_type(id("minecraft:ocelot")),
            Heightmap::MotionBlocking
        );
        assert_eq!(
            spawn_placement(id("minecraft:cod")).unwrap().heightmap,
            DEFAULT_HEIGHTMAP
        );
        assert!(spawn_placement(id("minecraft:item")).is_none());
    }

    #[test]
    fn sounds_name_real_events() {
        let events = static_registry("minecraft:sound_event").unwrap();
        assert!(
            MOB_SOUNDS
                .windows(2)
                .all(|w| w[0].entity_type < w[1].entity_type)
        );
        for s in MOB_SOUNDS {
            let t = entity_type(s.entity_type).unwrap();
            assert!(t.is_living(), "{}", t.name);
            for sound in [s.ambient, s.hurt, s.death].into_iter().flatten() {
                assert!(events.id_of(sound).is_some(), "{}: {sound}", t.name);
            }
        }
        let zombie = mob_sounds(id("minecraft:zombie")).unwrap();
        assert_eq!(zombie.ambient, Some("minecraft:entity.zombie.ambient"));
        assert_eq!(zombie.hurt, Some("minecraft:entity.zombie.hurt"));
        assert_eq!(zombie.death, Some("minecraft:entity.zombie.death"));
        assert!(mob_sounds(id("minecraft:item")).is_none());
    }
}
