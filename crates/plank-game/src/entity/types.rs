//! Per-type facts (M10 design D12): dimensions, eye height, the Spigot tracking range class,
//! the update interval, `track_deltas`, fire immunity, serialisable, summonable, living. The
//! values come from the data probe (`plank-data`'s entity table, W0-A).

use plank_data::entities::{ActivationType, MobCategory, entity_type};
use plank_data::registry::static_registry;

/// Spigot's `entity-tracking-range` class of a type (D2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackingClass {
    /// Players (128).
    Player,
    /// Animals (96).
    Animal,
    /// Monsters (96).
    Monster,
    /// Miscellaneous: items, orbs, falling blocks, TNT, frames, ... (96).
    Misc,
    /// Display entities (128).
    Display,
    /// Everything else (64).
    Other,
    /// Vanilla's range is 0 (markers): never tracked.
    Untracked,
    /// The ender dragon: Spigot keeps vanilla's range (10 chunks).
    EnderDragon,
}

impl TrackingClass {
    /// Spigot's default range for the class, in blocks (D2).
    pub const fn range(self) -> i32 {
        match self {
            Self::Player | Self::Display => 128,
            Self::Animal | Self::Monster | Self::Misc => 96,
            Self::Other => 64,
            Self::Untracked => 0,
            Self::EnderDragon => 160,
        }
    }

    const fn from_data(class: plank_data::entities::TrackingClass) -> Self {
        use plank_data::entities::TrackingClass as T;
        match class {
            T::None => Self::Untracked,
            T::Player => Self::Player,
            T::EnderDragon => Self::EnderDragon,
            T::Monster => Self::Monster,
            T::Animal => Self::Animal,
            T::Misc => Self::Misc,
            T::Display => Self::Display,
            T::Other => Self::Other,
        }
    }
}

/// What the rules and the tracker read about an entity type (D12).
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the type"
)]
pub struct EntityTypeInfo {
    /// Box width.
    pub width: f32,
    /// Box height.
    pub height: f32,
    /// Eye height.
    pub eye_height: f32,
    /// The tracking range class.
    pub tracking: TrackingClass,
    /// `EntityType.updateInterval` (`u32::MAX` for types that never send moves: frames,
    /// paintings, leash knots).
    pub update_interval: u32,
    /// `EntityType.trackDeltas`.
    pub track_deltas: bool,
    /// `EntityType.fireImmune`.
    pub fire_immune: bool,
    /// `EntityType.canSerialize`.
    pub serializable: bool,
    /// `EntityType.canSummon`.
    pub summonable: bool,
    /// The type has a default attribute supplier (a living entity).
    pub living: bool,
    /// Paper's activation type (the activation range the type uses, EA).
    pub activation: ActivationType,
    /// The mob category.
    pub category: MobCategory,
}

/// The facts of the type with registry id `type_id`.
pub fn info(type_id: i32) -> Option<EntityTypeInfo> {
    let t = entity_type(u16::try_from(type_id).ok()?)?;
    Some(EntityTypeInfo {
        width: t.width,
        height: t.height,
        eye_height: t.eye_height,
        tracking: TrackingClass::from_data(t.tracking),
        update_interval: t.update_interval.map_or(u32::MAX, u32::from),
        track_deltas: t.track_deltas,
        fire_immune: t.fire_immune,
        serializable: t.serializable,
        summonable: t.summonable,
        living: t.is_living(),
        activation: t.activation,
        category: t.category,
    })
}

/// The `minecraft:entity_type` registry id of `name` (`minecraft:item`, ...).
pub fn type_id(name: &str) -> Option<i32> {
    static_registry("minecraft:entity_type")
        .and_then(|registry| registry.id_of(name))
        .and_then(|id| i32::try_from(id).ok())
}

/// `EntityType.spawnDimensionsScale`: how much larger than the type's box the space that a
/// spawn needs is. The cube mobs spawn at any size, so the space must fit their largest one:
/// 4 for the slime and the magma cube, 2 for the sulfur cube, 1 for every other type.
pub fn spawn_dimensions_scale(type_id: i32) -> f32 {
    match type_name(type_id) {
        Some("minecraft:slime" | "minecraft:magma_cube") => 4.0,
        Some("minecraft:sulfur_cube") => 2.0,
        _ => 1.0,
    }
}

/// `EntityType.getSpawnAABB(x, y, z)`: the type's box scaled by
/// [`spawn_dimensions_scale`] (in `f32`, as vanilla), centred on `x`, `z` and standing on `y`.
/// `None` for an unknown type.
pub fn spawn_aabb(type_id: i32, x: f64, y: f64, z: f64) -> Option<[f64; 6]> {
    let info = info(type_id)?;
    let scale = spawn_dimensions_scale(type_id);
    let half = f64::from(scale * info.width / 2.0);
    let height = f64::from(scale * info.height);
    Some([x - half, y, z - half, x + half, y + height, z + half])
}

/// The registry name of the type with id `type_id`.
pub fn type_name(type_id: i32) -> Option<&'static str> {
    entity_type(u16::try_from(type_id).ok()?).map(|t| t.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the box holds f32 dimensions"
    )]
    fn spawn_boxes_scale_the_cube_mobs() {
        let id = |name: &str| type_id(name).unwrap();
        let size = |name: &str| {
            let b = spawn_aabb(id(name), 0.5, 10.0, 0.5).unwrap();
            ((b[3] - b[0]) as f32, (b[4] - b[1]) as f32, b[1])
        };
        // `EntityType.getSpawnAABB`: `spawnDimensionsScale × width` and `× height` in floats.
        assert_eq!(size("minecraft:slime"), (4.0 * 0.52, 4.0 * 0.52, 10.0));
        assert_eq!(size("minecraft:magma_cube"), (4.0 * 0.52, 4.0 * 0.52, 10.0));
        assert_eq!(size("minecraft:zombie"), (0.6, 1.95, 10.0));
        assert!((spawn_dimensions_scale(id("minecraft:cow")) - 1.0).abs() < f32::EPSILON);
        if let Some(sulfur) = type_id("minecraft:sulfur_cube") {
            assert!((spawn_dimensions_scale(sulfur) - 2.0).abs() < f32::EPSILON);
        }
    }
}

/// The entity class of `type_id`, without the `net.minecraft.world.entity.` prefix
/// (`monster.zombie.Frostbite`).
pub fn class(type_id: i32) -> Option<&'static str> {
    u16::try_from(type_id)
        .ok()
        .and_then(entity_type)
        .map(|t| t.class)
}

/// `entity instanceof Zombie`: the zombie and every subclass of the 26.4 class tree (husk,
/// drowned, frostbite, zombie villager, zombified piglin).
pub fn is_zombie(type_id: i32) -> bool {
    matches!(
        class(type_id),
        Some(
            "monster.zombie.Zombie"
                | "monster.zombie.Husk"
                | "monster.zombie.Drowned"
                | "monster.zombie.Frostbite"
                | "monster.zombie.ZombieVillager"
                | "monster.zombie.ZombifiedPiglin"
        )
    )
}

#[cfg(test)]
mod class_tests {
    use super::*;

    /// Every registered entity whose class is under `monster.zombie` is a zombie (a new
    /// zombie subclass is caught here), and there are exactly the six of 26.4.
    #[test]
    fn the_zombie_class_covers_every_zombie_type() {
        let mut zombies = Vec::new();
        for id in 0..plank_data::entities::ENTITY_TYPES.len() {
            let Some(class) = class(i32::try_from(id).unwrap()) else {
                continue;
            };
            if class.starts_with("monster.zombie.") {
                assert!(is_zombie(i32::try_from(id).unwrap()), "{class}");
                zombies.push(class);
            }
        }
        zombies.sort_unstable();
        assert_eq!(
            zombies,
            [
                "monster.zombie.Drowned",
                "monster.zombie.Frostbite",
                "monster.zombie.Husk",
                "monster.zombie.Zombie",
                "monster.zombie.ZombieVillager",
                "monster.zombie.ZombifiedPiglin",
            ]
        );
    }
}
