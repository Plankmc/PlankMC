//! Game data embedded in the binary, copied from `data/<version>/` by `cargo xtask codegen`.
//!
//! Every data set exists once per supported version; the accessor selects one by
//! [`plank_data::GameVersion`].

/// Default components of every item (`data/<version>/item_components.json`): `{"common":
/// {type: value}, "items": {item: {type: value}}}` with items in network id order. The defaults
/// of an item are `common` overlaid with its own entry (see `xtask/src/extract_game.rs`).
pub const ITEM_COMPONENTS_JSON_26_3: &str = include_str!("generated/item_components_26_3.json");

/// The 26.4 counterpart of [`ITEM_COMPONENTS_JSON_26_3`].
pub const ITEM_COMPONENTS_JSON_26_4: &str = include_str!("generated/item_components_26_4.json");

/// The item component document of `version`.
pub fn item_components_json(version: plank_data::GameVersion) -> &'static str {
    match version {
        plank_data::GameVersion::V26_3 => ITEM_COMPONENTS_JSON_26_3,
        plank_data::GameVersion::V26_4 => ITEM_COMPONENTS_JSON_26_4,
    }
}
