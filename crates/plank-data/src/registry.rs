//! Registries: ordered lists of identifiers whose index is the network id.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// A registry's entries sorted by name, with their ids ([`Registry::id_of`]).
type SortedEntries = [(&'static str, u32)];

/// Registries up to this size are searched linearly by [`Registry::id_of`].
const LINEAR_LOOKUP: usize = 32;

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
        if self.entries.len() <= LINEAR_LOOKUP {
            return self
                .entries
                .iter()
                .position(|e| *e == entry)
                .and_then(|i| u32::try_from(i).ok());
        }
        thread_local! {
            /// Per entry list (by address: the lists are `'static`), its entries sorted by
            /// name with their ids, built on first use (sound events alone are thousands).
            static SORTED: RefCell<HashMap<(usize, usize), Rc<SortedEntries>>> =
                RefCell::default();
        }
        let key = (self.entries.as_ptr() as usize, self.entries.len());
        let sorted = SORTED.with(|cache| {
            Rc::clone(cache.borrow_mut().entry(key).or_insert_with(|| {
                let mut sorted: Vec<(&'static str, u32)> = self
                    .entries
                    .iter()
                    .enumerate()
                    .filter_map(|(i, e)| Some((*e, u32::try_from(i).ok()?)))
                    .collect();
                sorted.sort_unstable();
                sorted.into()
            }))
        });
        // The first of equal names: the lowest id, as the linear search finds.
        let at = sorted.partition_point(|(name, _)| *name < entry);
        sorted
            .get(at)
            .filter(|(name, _)| *name == entry)
            .map(|(_, id)| *id)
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
#[path = "generated/registries_26_3.rs"]
mod static_registries_26_3;

#[rustfmt::skip]
#[path = "generated/registries_26_4.rs"]
mod static_registries_26_4;

#[rustfmt::skip]
#[path = "generated/synced_26_3.rs"]
mod synced_26_3;

#[rustfmt::skip]
#[path = "generated/synced_26_4.rs"]
mod synced_26_4;

#[rustfmt::skip]
#[path = "generated/registry_data_26_3.rs"]
mod registry_data_26_3;

#[rustfmt::skip]
#[path = "generated/registry_data_26_4.rs"]
mod registry_data_26_4;

pub use static_registries::STATIC_REGISTRIES;
pub use synced::SYNCED_REGISTRIES;

/// The synchronized registries of `version`, entries in that version's network id order.
pub fn synced_registries(version: crate::GameVersion) -> &'static [Registry] {
    match version {
        crate::GameVersion::V26_3 => synced_26_3::SYNCED_REGISTRIES,
        crate::GameVersion::V26_4 => synced_26_4::SYNCED_REGISTRIES,
    }
}

/// The version's synchronized registry data: `(registry, [(entry, JSON)])`, entries in
/// network id order.
pub fn registry_data_tables(
    version: crate::GameVersion,
) -> &'static [(&'static str, &'static [(&'static str, &'static str)])] {
    match version {
        crate::GameVersion::V26_3 => registry_data_26_3::REGISTRY_DATA,
        crate::GameVersion::V26_4 => registry_data_26_4::REGISTRY_DATA,
    }
}

/// The vanilla data (JSON, as written by the data generator) of every entry of a synchronized
/// registry, in network id order, of the version this server runs. Sent to clients that do not
/// confirm the core data pack.
pub fn registry_data(name: &str) -> Option<&'static [(&'static str, &'static str)]> {
    registry_data_tables(crate::game_data::current())
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, entries)| *entries)
}

/// Whether the running version knows the canonical registry entry `id` of `registry`.
///
/// The canonical registries are 26.4's; a 26.3 session lacks the entries 26.4 added
/// ([`crate::translation::RegistryTranslation::has_26_3`]). A registry with no translation
/// table is the same in both versions.
pub fn entry_in_version(registry: &str, id: u32) -> bool {
    if crate::game_data::current() == crate::GameVersion::V26_4 {
        return true;
    }
    crate::translation::REGISTRIES
        .iter()
        .find(|table| table.registry == registry)
        .is_none_or(|table| table.has_26_3(id))
}

/// The canonical id of the registry entry `name` of `registry` when the running version
/// knows it ([`entry_in_version`]): the one gate for names that come from outside.
///
/// A name only 26.3 has (a particle merged into another, a flowing fluid, a renamed argument
/// type) has no canonical id of its own; a 26.3 session accepts it through the canonical
/// entry the [`crate::translation::LEGACY`] decision names for it. A legacy entry with no
/// canonical stand-in (the empty sound) stays unresolvable by name.
pub fn id_in_version(registry: &str, name: &str) -> Option<u32> {
    let entries = static_registry(registry).or_else(|| synced_registry(registry))?;
    if let Some(id) = entries.id_of(name) {
        return entry_in_version(registry, id).then_some(id);
    }
    if crate::game_data::current() != crate::GameVersion::V26_3 {
        return None;
    }
    crate::translation::LEGACY
        .iter()
        .find(|legacy| legacy.registry == registry && legacy.entry == name)?
        .canonical
        .iter()
        .find_map(|canonical| entries.id_of(canonical))
}

/// Whether the running version knows the registry entry `name` of `registry`.
pub fn name_in_version(registry: &str, name: &str) -> bool {
    id_in_version(registry, name).is_some()
}

/// Whether the running version's own registry `registry` has an entry named `name`, including
/// an entry only that version has (which [`id_in_version`] cannot name because it has no
/// canonical id, like 26.3's `minecraft:intentionally_empty` sound).
pub fn own_name_in_version(registry: &str, name: &str) -> bool {
    let version = crate::game_data::current();
    static_registry_for(version, registry)
        .or_else(|| synced_registry_for(version, registry))
        .is_some_and(|entries| entries.id_of(name).is_some())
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

fn find_static(registries: &'static [Registry], name: &str) -> Option<&'static Registry> {
    registries
        .binary_search_by(|r| r.name.cmp(name))
        .ok()
        .map(|i| &registries[i])
}

fn find_synced(registries: &'static [Registry], name: &str) -> Option<&'static Registry> {
    registries.iter().find(|r| r.name == name)
}

/// The built-in registry `name` as `version` defines it (ADR 0030 amendment A1, stage D1).
///
/// The decoders that read a version's embedded JSON resolve names against that version's
/// entries, not the canonical ones: an entry the canonical tables lack still has to decode.
pub fn static_registry_for(version: crate::GameVersion, name: &str) -> Option<&'static Registry> {
    match version {
        crate::GameVersion::V26_3 => find_static(static_registries_26_3::STATIC_REGISTRIES, name),
        crate::GameVersion::V26_4 => find_static(static_registries_26_4::STATIC_REGISTRIES, name),
    }
}

/// The synchronized registry `name` as `version` defines it (see [`static_registry_for`]).
pub fn synced_registry_for(version: crate::GameVersion, name: &str) -> Option<&'static Registry> {
    match version {
        crate::GameVersion::V26_3 => find_synced(synced_26_3::SYNCED_REGISTRIES, name),
        crate::GameVersion::V26_4 => find_synced(synced_26_4::SYNCED_REGISTRIES, name),
    }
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
        assert_eq!(biomes.id_of("minecraft:plains"), Some(42));
        let biomes_26_3 =
            synced_registry_for(crate::GameVersion::V26_3, "minecraft:worldgen/biome").unwrap();
        assert_eq!(biomes_26_3.id_of("minecraft:plains"), Some(41));
        let dims = synced_registry("minecraft:dimension_type").unwrap();
        assert_eq!(dims.id_of("minecraft:overworld"), Some(0));
        assert_eq!(dims.id_of("minecraft:the_nether"), Some(3));
    }

    /// The content gate over every registry, from the data tables (no typed list): a name
    /// only one version has is known only there, a shared name in both. A registry added to
    /// the data without a gate table fails here.
    #[test]
    fn every_registry_entry_follows_the_running_version() {
        let both = [crate::GameVersion::V26_3, crate::GameVersion::V26_4];
        for version in both {
            crate::game_data::with_version(version, || {
                for table in crate::translation::REGISTRIES {
                    // Registries Plank does not keep (no static or synced table) cannot be
                    // looked up by name in either version.
                    if static_registry(table.registry).is_none()
                        && synced_registry(table.registry).is_none()
                    {
                        continue;
                    }
                    for name in table.only_26_4 {
                        assert_eq!(
                            name_in_version(table.registry, name),
                            version == crate::GameVersion::V26_4,
                            "{} {name}",
                            table.registry
                        );
                    }
                    // A 26.3-only name is accepted by a 26.3 session through the
                    // canonical stand-in its LEGACY decision names, and unknown in 26.4.
                    for name in table.only_26_3 {
                        if version == crate::GameVersion::V26_4 {
                            assert!(
                                !name_in_version(table.registry, name),
                                "{} {name} is 26.3-only",
                                table.registry
                            );
                        } else {
                            let stands_for_it = crate::translation::LEGACY
                                .iter()
                                .find(|legacy| {
                                    legacy.registry == table.registry && legacy.entry == *name
                                })
                                .is_some_and(|legacy| !legacy.canonical.is_empty());
                            assert_eq!(
                                name_in_version(table.registry, name),
                                stands_for_it,
                                "{} {name}",
                                table.registry
                            );
                        }
                    }
                    let Some(registry) =
                        static_registry(table.registry).or_else(|| synced_registry(table.registry))
                    else {
                        continue;
                    };
                    for (canonical, counterpart) in table.to_26_3.iter().enumerate() {
                        if counterpart.is_none() {
                            continue;
                        }
                        let Some(name) = registry.entries.get(canonical) else {
                            continue;
                        };
                        assert!(
                            name_in_version(table.registry, name),
                            "{} {name} is shared",
                            table.registry
                        );
                    }
                }
            });
        }
    }

    #[test]
    fn all_synced_registries_are_present() {
        assert_eq!(SYNCED_REGISTRIES.len(), 34);
        assert_eq!(SYNCED_REGISTRIES[0].name, "minecraft:worldgen/biome");
        assert_eq!(
            SYNCED_REGISTRIES[33].name, "minecraft:dispense_behavior",
            "26.4 appends block_sound_set and dispense_behavior in vanilla's order"
        );
        assert_eq!(
            synced_registries(crate::GameVersion::V26_3).len(),
            32,
            "26.3 has two synchronized registries fewer"
        );
    }
}
