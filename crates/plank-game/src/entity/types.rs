//! Per-type facts (M10 design D12): dimensions, eye height, the Spigot tracking range class,
//! the update interval, `track_deltas`, fire immunity, serialisable, summonable, living. The
//! values come from the data probe (`plank-data`'s entity table, W0-A).
//!
//! W0 stub: the registry ids resolve; [`info`] answers `None` until ES (W1) wires the probe
//! table.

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
}

impl TrackingClass {
    /// Spigot's default range for the class, in blocks (D2).
    pub const fn range(self) -> i32 {
        match self {
            Self::Player | Self::Display => 128,
            Self::Animal | Self::Monster | Self::Misc => 96,
            Self::Other => 64,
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
    /// `EntityType.updateInterval`.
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
}

/// The facts of the type with registry id `type_id`.
pub fn info(type_id: i32) -> Option<EntityTypeInfo> {
    let _ = type_id;
    None
}

/// The `minecraft:entity_type` registry id of `name` (`minecraft:item`, ...).
pub fn type_id(name: &str) -> Option<i32> {
    static_registry("minecraft:entity_type")
        .and_then(|registry| registry.id_of(name))
        .and_then(|id| i32::try_from(id).ok())
}
