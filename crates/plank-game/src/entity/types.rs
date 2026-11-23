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

/// The registry name of the type with id `type_id`.
pub fn type_name(type_id: i32) -> Option<&'static str> {
    entity_type(u16::try_from(type_id).ok()?).map(|t| t.name)
}
