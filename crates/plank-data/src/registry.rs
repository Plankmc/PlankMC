//! Registries: ordered lists of identifiers whose index is the network id.

/// A registry: a name and its entries in network id order.
#[derive(Debug)]
pub struct Registry {
    /// Registry identifier, e.g. `minecraft:block`.
    pub name: &'static str,
    /// Entry identifiers; the index of an entry is its network id.
    pub entries: &'static [&'static str],
}

impl Registry {
    /// The network id of `entry` (full identifier, e.g. `minecraft:plains`).
    pub fn id_of(&self, entry: &str) -> Option<u32> {
        self.entries
            .iter()
            .position(|e| *e == entry)
            .and_then(|i| u32::try_from(i).ok())
    }

    /// The entry with network id `id`.
    pub fn entry(&self, id: u32) -> Option<&'static str> {
        self.entries.get(usize::try_from(id).ok()?).copied()
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the registry has no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[rustfmt::skip]
#[path = "generated/registries.rs"]
mod static_registries;

#[rustfmt::skip]
#[path = "generated/synced.rs"]
mod synced;

#[rustfmt::skip]
#[path = "generated/registry_data.rs"]
mod registry_data;

pub use registry_data::REGISTRY_DATA;
pub use static_registries::STATIC_REGISTRIES;
pub use synced::SYNCED_REGISTRIES;

/// The vanilla data (JSON, as written by the data generator) of every entry of a synchronized
/// registry, in network id order. Sent to clients that do not confirm the core data pack.
pub fn registry_data(name: &str) -> Option<&'static [(&'static str, &'static str)]> {
    REGISTRY_DATA
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, entries)| *entries)
}

/// Looks up a built-in (static) registry by name, e.g. `minecraft:block`.
pub fn static_registry(name: &str) -> Option<&'static Registry> {
    STATIC_REGISTRIES
        .binary_search_by(|r| r.name.cmp(name))
        .ok()
        .map(|i| &STATIC_REGISTRIES[i])
}

/// Looks up a synchronized data-driven registry by name, e.g. `minecraft:worldgen/biome`.
pub fn synced_registry(name: &str) -> Option<&'static Registry> {
    SYNCED_REGISTRIES.iter().find(|r| r.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_registries_are_sorted_for_binary_search() {
        assert!(STATIC_REGISTRIES.windows(2).all(|w| w[0].name < w[1].name));
        assert!(static_registry("minecraft:block").is_some());
        assert!(static_registry("minecraft:nope").is_none());
    }

    #[test]
    fn biome_and_dimension_ids_match_vanilla_order() {
        let biomes = synced_registry("minecraft:worldgen/biome").unwrap();
        assert_eq!(biomes.id_of("minecraft:badlands"), Some(0));
        assert_eq!(biomes.id_of("minecraft:plains"), Some(41));
        let dims = synced_registry("minecraft:dimension_type").unwrap();
        assert_eq!(dims.id_of("minecraft:overworld"), Some(0));
        assert_eq!(dims.id_of("minecraft:the_nether"), Some(3));
    }

    #[test]
    fn all_synced_registries_are_present() {
        assert_eq!(SYNCED_REGISTRIES.len(), 32);
        assert_eq!(SYNCED_REGISTRIES[0].name, "minecraft:worldgen/biome");
    }
}
