//! Enchantment providers (M11e): the `minecraft:enchantment_provider` registry - the
//! enchantments a mob's equipment or a raid raider's weapon gets from a named provider.
//!
//! `cargo xtask extract-data` copies every entry from the vanilla data pack into
//! `data/<version>/enchantment_providers.json`; the table here holds each entry as minified
//! JSON, as the data pack writes it. `plank_game::enchant::provider` decodes and applies them.

#[rustfmt::skip]
#[path = "generated/enchantment_providers.rs"]
mod generated;

pub use generated::PROVIDERS;

/// The JSON of the `minecraft:enchantment_provider` entry `id` (e.g. `minecraft:raid/vindicator`).
pub fn provider(id: &str) -> Option<&'static str> {
    PROVIDERS
        .binary_search_by(|(entry, _)| entry.cmp(&id))
        .ok()
        .map(|index| PROVIDERS[index].1)
}
