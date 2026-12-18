//! Dimension types (world height, sky light, the fluid attributes, ...).

use std::sync::OnceLock;

/// The subset of a vanilla dimension type the server needs.
#[derive(Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the vanilla dimension type"
)]
pub struct DimensionType {
    /// Identifier, e.g. `minecraft:overworld`.
    pub name: &'static str,
    /// Lowest buildable Y.
    pub min_y: i32,
    /// Total buildable height (a multiple of 16).
    pub height: i32,
    /// Height used by portals and chorus fruit.
    pub logical_height: i32,
    /// Whether the dimension has sky light.
    pub has_skylight: bool,
    /// Whether the dimension has a bedrock ceiling.
    pub has_ceiling: bool,
    /// Coordinate scale relative to the overworld.
    pub coordinate_scale: f64,
    /// The `minecraft:gameplay/fast_lava` environment attribute (default `false`): lava flows
    /// faster and farther (the nether). Vanilla reads the dimension's value, never a biome's.
    pub fast_lava: bool,
    /// The `minecraft:gameplay/water_evaporates` environment attribute (default `false`): water
    /// buckets evaporate, broken or melting ice leaves no water and wet sponges dry (the
    /// nether). Vanilla reads it at a position, so a biome could override it, but no vanilla
    /// biome sets it: the dimension's value is the answer everywhere.
    pub water_evaporates: bool,
}

impl DimensionType {
    /// Number of 16-block chunk sections in a column.
    pub fn section_count(&self) -> usize {
        usize::try_from(self.height / 16).unwrap_or(0)
    }

    /// Y of the lowest section (`min_y >> 4`).
    pub const fn min_section_y(&self) -> i32 {
        self.min_y >> 4
    }
}

#[rustfmt::skip]
#[path = "generated/dimension_types.rs"]
mod generated;

pub use generated::DIMENSION_TYPES;

/// One dimension type as read from the official server jar (the fields [`DimensionType`]
/// keeps), before installation.
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the vanilla dimension type"
)]
pub struct DimensionTypeData {
    /// Identifier, e.g. `minecraft:overworld`.
    pub name: String,
    /// Lowest buildable Y.
    pub min_y: i32,
    /// Total buildable height (a multiple of 16).
    pub height: i32,
    /// Height used by portals and chorus fruit.
    pub logical_height: i32,
    /// Whether the dimension has sky light.
    pub has_skylight: bool,
    /// Whether the dimension has a bedrock ceiling.
    pub has_ceiling: bool,
    /// Coordinate scale relative to the overworld.
    pub coordinate_scale: f64,
    /// The `gameplay/fast_lava` environment attribute (default `false`).
    pub fast_lava: bool,
    /// The `gameplay/water_evaporates` environment attribute (default `false`).
    pub water_evaporates: bool,
}

/// The canonical dimension types read from the official server jar, installed at startup.
static INSTALLED: OnceLock<&'static [DimensionType]> = OnceLock::new();

/// Installs the canonical dimension types read from the official server jar, in registry
/// order. Idempotent: the first install wins. Returns whether this call installed them.
pub fn install_dimension_types(entries: impl IntoIterator<Item = DimensionTypeData>) -> bool {
    let types: Vec<DimensionType> = entries
        .into_iter()
        .map(|data| DimensionType {
            name: Box::leak(data.name.into_boxed_str()),
            min_y: data.min_y,
            height: data.height,
            logical_height: data.logical_height,
            has_skylight: data.has_skylight,
            has_ceiling: data.has_ceiling,
            coordinate_scale: data.coordinate_scale,
            fast_lava: data.fast_lava,
            water_evaporates: data.water_evaporates,
        })
        .collect();
    INSTALLED.set(Box::leak(types.into_boxed_slice())).is_ok()
}

/// The canonical dimension types installed from the official server jar, if installed.
pub fn installed_dimension_types() -> Option<&'static [DimensionType]> {
    INSTALLED.get().copied()
}

/// Looks up a dimension type by identifier.
pub fn dimension_type(name: &str) -> Option<&'static DimensionType> {
    DIMENSION_TYPES.iter().find(|d| d.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overworld_dimensions() {
        let overworld = dimension_type("minecraft:overworld").unwrap();
        assert_eq!(overworld.min_y, -64);
        assert_eq!(overworld.height, 384);
        assert_eq!(overworld.section_count(), 24);
        assert!(overworld.has_skylight);
    }

    #[test]
    fn dimension_fluid_attributes() {
        let fluids = |name| {
            let d = dimension_type(name).unwrap();
            (d.fast_lava, d.water_evaporates)
        };
        assert_eq!(fluids("minecraft:overworld"), (false, false));
        assert_eq!(fluids("minecraft:overworld_caves"), (false, false));
        assert_eq!(fluids("minecraft:the_end"), (false, false));
        assert_eq!(fluids("minecraft:the_nether"), (true, true));
    }
}
