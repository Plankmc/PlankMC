//! Dimension types (world height, sky light, ...).

/// The subset of a vanilla dimension type the server needs.
#[derive(Debug)]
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
}
