//! Game data embedded in the binary, copied from `data/<version>/` by `cargo xtask codegen`.

/// Default components of every item (`data/<version>/item_components.json`): `{"common":
/// {type: value}, "items": {item: {type: value}}}` with items in network id order. The defaults
/// of an item are `common` overlaid with its own entry (see `xtask/src/extract_game.rs`).
pub const ITEM_COMPONENTS_JSON: &str = include_str!("generated/item_components.json");
