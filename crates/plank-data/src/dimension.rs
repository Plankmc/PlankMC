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

/// The canonical dimension types, read from the official server jar at startup and
/// installed with [`install_dimension_types`]. Dereferences to the
/// installed table, so the name keeps serving the canonical types as before; reading it
/// before the install panics.
#[derive(Debug, Clone, Copy)]
pub struct DimensionTypes;

/// The installed dimension types, failing loudly when they have not been installed yet.
fn required_dimension_types() -> &'static [DimensionType] {
    installed_dimension_types()
        .unwrap_or_else(|| crate::registry::panic_not_installed("the dimension types"))
}

impl std::ops::Deref for DimensionTypes {
    type Target = [DimensionType];

    fn deref(&self) -> &Self::Target {
        required_dimension_types()
    }
}

impl IntoIterator for DimensionTypes {
    type Item = &'static DimensionType;
    type IntoIter = std::slice::Iter<'static, DimensionType>;

    fn into_iter(self) -> Self::IntoIter {
        required_dimension_types().iter()
    }
}

impl IntoIterator for &DimensionTypes {
    type Item = &'static DimensionType;
    type IntoIter = std::slice::Iter<'static, DimensionType>;

    fn into_iter(self) -> Self::IntoIter {
        required_dimension_types().iter()
    }
}

/// The canonical dimension types (see [`DimensionTypes`]).
pub static DIMENSION_TYPES: DimensionTypes = DimensionTypes;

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
///
/// # Panics
/// Panics when the dimension types have not been installed yet.
pub fn dimension_type(name: &str) -> Option<&'static DimensionType> {
    DIMENSION_TYPES.iter().find(|d| d.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Installs the canonical dimension types read from the official server jar into this
    /// copy of the crate (see the lang tests for why the install is local).
    fn install() {
        let canonical = crate::translation::canonical_version();
        let release =
            plank_mojang::game_version(canonical.release_name()).expect("a listed release");
        let loaded = plank_mojang::testing::assets_for(release)
            .expect("official server jar")
            .registry_data()
            .expect("registry data");
        // The loaded fields are of the other copy's type; take them field by field.
        install_dimension_types(
            loaded
                .dimension_types
                .into_iter()
                .map(|data| DimensionTypeData {
                    name: data.name,
                    min_y: data.min_y,
                    height: data.height,
                    logical_height: data.logical_height,
                    has_skylight: data.has_skylight,
                    has_ceiling: data.has_ceiling,
                    coordinate_scale: data.coordinate_scale,
                    fast_lava: data.fast_lava,
                    water_evaporates: data.water_evaporates,
                })
                .collect::<Vec<_>>(),
        );
    }

    #[test]
    fn overworld_dimensions() {
        install();
        let overworld = dimension_type("minecraft:overworld").unwrap();
        assert_eq!(overworld.min_y, -64);
        assert_eq!(overworld.height, 384);
        assert_eq!(overworld.section_count(), 24);
        assert!(overworld.has_skylight);
    }

    #[test]
    fn dimension_fluid_attributes() {
        install();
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
