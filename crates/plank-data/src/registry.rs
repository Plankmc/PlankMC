//! Registries: ordered lists of identifiers whose index is the network id.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::OnceLock;

/// A registry's entries sorted by name, with their ids ([`Registry::id_of`]).
type SortedEntries = [(&'static str, u32)];

/// Registries up to this size are searched linearly by [`Registry::id_of`].
const LINEAR_LOOKUP: usize = 32;

/// `name` with its namespace: an identifier written without one, or with an empty one, is a
/// `minecraft` name. A name that already has one is borrowed as it is (no allocation), and
/// nothing is validated: an invalid name stays one that no registry knows.
pub fn full_name(name: &str) -> Cow<'_, str> {
    match name.find(':') {
        Some(0) => Cow::Owned(format!("minecraft{name}")),
        Some(_) => Cow::Borrowed(name),
        None => Cow::Owned(format!("minecraft:{name}")),
    }
}

/// A registry: a name and its entries in network id order.
#[derive(Debug)]
pub struct Registry {
    /// Registry identifier, e.g. `minecraft:block`.
    pub name: &'static str,
    /// Entry identifiers; the index of an entry is its network id.
    pub entries: &'static [&'static str],
}

impl Registry {
    /// The network id of `entry` (an identifier, e.g. `minecraft:plains` or `plains`:
    /// [`full_name`]).
    pub fn id_of(&self, entry: &str) -> Option<u32> {
        let entry = &*full_name(entry);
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
#[path = "generated/registries_26_3.rs"]
mod static_registries_26_3;

#[rustfmt::skip]
#[path = "generated/registries_26_4.rs"]
mod static_registries_26_4;

pub use static_registries::STATIC_REGISTRIES;

/// The canonical synchronized registries, read from the official server jar at startup and
/// installed with [`install_synced_registries`]. Dereferences to the
/// installed tables, so the name keeps serving the canonical list as before; reading it
/// before the install panics (see [`synced_registries`]).
#[derive(Debug, Clone, Copy)]
pub struct SyncedRegistries;

impl std::ops::Deref for SyncedRegistries {
    type Target = [Registry];

    fn deref(&self) -> &Self::Target {
        synced_registries(crate::translation::canonical_version())
    }
}

impl IntoIterator for SyncedRegistries {
    type Item = &'static Registry;
    type IntoIter = std::slice::Iter<'static, Registry>;

    fn into_iter(self) -> Self::IntoIter {
        synced_registries(crate::translation::canonical_version()).iter()
    }
}

impl IntoIterator for &SyncedRegistries {
    type Item = &'static Registry;
    type IntoIter = std::slice::Iter<'static, Registry>;

    fn into_iter(self) -> Self::IntoIter {
        synced_registries(crate::translation::canonical_version()).iter()
    }
}

/// The canonical synchronized registries (see [`SyncedRegistries`]).
pub static SYNCED_REGISTRIES: SyncedRegistries = SyncedRegistries;

/// The data-driven registries synchronized during configuration, in vanilla's send order.
///
/// This order is vanilla code, not data in the jar, so it stays here as a hand-kept list;
/// the entries of each registry are read from the official server jar at startup.
pub const SYNCED_REGISTRY_NAMES: &[&str] = &[
    "minecraft:worldgen/biome",
    "minecraft:chat_type",
    "minecraft:trim_pattern",
    "minecraft:trim_material",
    "minecraft:wolf_variant",
    "minecraft:wolf_sound_variant",
    "minecraft:pig_variant",
    "minecraft:pig_sound_variant",
    "minecraft:frog_variant",
    "minecraft:cat_variant",
    "minecraft:cat_sound_variant",
    "minecraft:cow_sound_variant",
    "minecraft:cow_variant",
    "minecraft:chicken_sound_variant",
    "minecraft:chicken_variant",
    "minecraft:zombie_nautilus_variant",
    "minecraft:painting_variant",
    "minecraft:sulfur_cube_archetype",
    "minecraft:dimension_type",
    "minecraft:damage_type",
    "minecraft:banner_pattern",
    "minecraft:enchantment",
    "minecraft:jukebox_song",
    "minecraft:instrument",
    "minecraft:test_environment",
    "minecraft:test_instance",
    "minecraft:dialog",
    "minecraft:world_clock",
    "minecraft:timeline",
    "minecraft:decorated_pot_pattern",
    "minecraft:block_transformer",
    "minecraft:worldgen/block_state_provider",
];

/// The synchronized registries added after 26.3, in vanilla's send order (they follow the
/// shared list): 26.4 synchronizes the block sound sets and the dispense behaviours.
pub const SYNCED_REGISTRY_NAMES_26_4: &[&str] =
    &["minecraft:block_sound_set", "minecraft:dispense_behavior"];

/// Every synchronized registry of `version`, in vanilla's send order.
pub fn synced_registry_names(
    version: crate::GameVersion,
) -> impl Iterator<Item = &'static str> + Clone {
    let extra: &'static [&'static str] = match version {
        crate::GameVersion::V26_4 => SYNCED_REGISTRY_NAMES_26_4,
        crate::GameVersion::V26_3 => &[],
    };
    SYNCED_REGISTRY_NAMES.iter().chain(extra).copied()
}

/// The synchronized registry tables read from the official server jar, installed at startup,
/// one slot per version.
static INSTALLED_SYNCED: [OnceLock<&'static [Registry]>; 2] = [OnceLock::new(), OnceLock::new()];

/// `(registry, [(entry, JSON)])` for every synchronized registry.
type RegistryDataTable = [(&'static str, &'static [(&'static str, &'static str)])];

/// The synchronized registry entry data read from the official server jar, per version.
static INSTALLED_DATA: [OnceLock<&'static RegistryDataTable>; 2] =
    [OnceLock::new(), OnceLock::new()];

fn installed_slot<T>(slots: &[OnceLock<T>; 2], version: crate::GameVersion) -> &OnceLock<T> {
    match version {
        crate::GameVersion::V26_3 => &slots[0],
        crate::GameVersion::V26_4 => &slots[1],
    }
}

/// Installs the synchronized registries of `version` read from its official server jar:
/// `(registry, [(entry, JSON)])` in send order, entries in network id order (the same shape
/// [`registry_data_tables`] serves). Idempotent: the first install wins. Returns whether
/// this call installed them.
pub fn install_synced_registries(
    version: crate::GameVersion,
    registries: impl IntoIterator<Item = (String, Vec<(String, String)>)>,
) -> bool {
    let mut synced: Vec<Registry> = Vec::new();
    let mut data: Vec<(&'static str, &'static [(&'static str, &'static str)])> = Vec::new();
    for (name, entries) in registries {
        let name: &'static str = Box::leak(name.into_boxed_str());
        let mut entry_names: Vec<&'static str> = Vec::with_capacity(entries.len());
        let mut data_entries: Vec<(&'static str, &'static str)> = Vec::with_capacity(entries.len());
        for (entry, json) in entries {
            let entry: &'static str = Box::leak(entry.into_boxed_str());
            let json: &'static str = Box::leak(json.into_boxed_str());
            entry_names.push(entry);
            data_entries.push((entry, json));
        }
        let entry_names: &'static [&'static str] = Box::leak(entry_names.into_boxed_slice());
        let data_entries: &'static [(&'static str, &'static str)] =
            Box::leak(data_entries.into_boxed_slice());
        synced.push(Registry {
            name,
            entries: entry_names,
        });
        data.push((name, data_entries));
    }
    let synced: &'static [Registry] = Box::leak(synced.into_boxed_slice());
    let data: &'static RegistryDataTable = Box::leak(data.into_boxed_slice());
    if installed_slot(&INSTALLED_SYNCED, version)
        .set(synced)
        .is_ok()
    {
        let _ = installed_slot(&INSTALLED_DATA, version).set(data);
        true
    } else {
        false
    }
}

/// The synchronized registries installed for `version`, if the jar data has been installed.
pub fn installed_synced_registries(version: crate::GameVersion) -> Option<&'static [Registry]> {
    installed_slot(&INSTALLED_SYNCED, version).get().copied()
}

/// The synchronized registry entry data installed for `version`, if it has been installed.
pub fn installed_registry_data(version: crate::GameVersion) -> Option<&'static RegistryDataTable> {
    installed_slot(&INSTALLED_DATA, version).get().copied()
}

/// Fails loudly when data read from the official server jar is read before it was
/// installed: a forgotten install must never look like an empty registry. Server
/// start-up installs the data before the world opens; tests install it with
/// `plank_mojang::testing::install_registries()`.
pub(crate) fn panic_not_installed(what: &str) -> ! {
    panic!(
        "{what} was read before the registry data was installed: server start-up loads it \
         from the official server jar; tests call plank_mojang::testing::install_registries()"
    )
}

/// The synchronized registries of `version`, entries in that version's network id order:
/// the tables read from the official server jar and installed at startup.
///
/// # Panics
/// Panics when `version`'s registry data has not been installed yet.
pub fn synced_registries(version: crate::GameVersion) -> &'static [Registry] {
    installed_synced_registries(version).unwrap_or_else(|| {
        panic_not_installed(&format!(
            "the synchronized registries of {}",
            version.family()
        ))
    })
}

/// The version's synchronized registry data: `(registry, [(entry, JSON)])`, entries in
/// network id order, from the official server jar and installed at startup.
///
/// # Panics
/// Panics when `version`'s registry data has not been installed yet.
pub fn registry_data_tables(
    version: crate::GameVersion,
) -> &'static [(&'static str, &'static [(&'static str, &'static str)])] {
    installed_registry_data(version).unwrap_or_else(|| {
        panic_not_installed(&format!(
            "the synchronized registry data of {}",
            version.family()
        ))
    })
}

/// The vanilla data (JSON, as written by the data generator) of every entry of a synchronized
/// registry, in network id order, of the version this server runs. Sent to clients that do not
/// confirm the core data pack.
///
/// # Panics
/// Panics when the running version's registry data has not been installed yet.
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
    crate::translation::registry(registry).is_none_or(|table| table.has_26_3(id))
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
    let name = &*full_name(name);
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
    find_synced(synced_registries(version), name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Installs both releases' registry data read from the official server jars into this
    /// copy of the crate (in this crate's tests the copy plank-mojang installs into is a
    /// different one, as in the lang tests).
    fn install() {
        for version in crate::game_version::ALL {
            let release =
                plank_mojang::game_version(version.release_name()).expect("a listed release");
            let loaded = plank_mojang::testing::assets_for(release)
                .expect("official server jar")
                .registry_data()
                .expect("registry data");
            install_synced_registries(version, loaded.synced);
            if version == crate::translation::canonical_version() {
                // The loaded fields are of the other copy's type; take them field by field.
                crate::dimension::install_dimension_types(
                    loaded
                        .dimension_types
                        .into_iter()
                        .map(|data| crate::dimension::DimensionTypeData {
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
        }
    }

    #[test]
    fn static_registries_are_sorted_for_binary_search() {
        assert!(STATIC_REGISTRIES.windows(2).all(|w| w[0].name < w[1].name));
        assert!(static_registry("minecraft:block").is_some());
        assert!(static_registry("minecraft:nope").is_none());
    }

    #[test]
    fn biome_and_dimension_ids_match_vanilla_order() {
        install();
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
        install();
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
        install();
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

    /// An identifier without a namespace means `minecraft`, in a lookup of either release;
    /// an invalid one stays unknown, and so does a name only the other release has.
    #[test]
    fn a_name_without_a_namespace_is_a_minecraft_name() {
        install();
        for version in crate::game_version::ALL {
            crate::game_data::with_version(version, || {
                for (registry, path) in [
                    ("minecraft:item", "stone"),
                    ("minecraft:entity_type", "pig"),
                    ("minecraft:mob_effect", "speed"),
                    ("minecraft:villager_profession", "farmer"),
                    ("minecraft:block_entity_type", "chest"),
                    ("minecraft:painting_variant", "kebab"),
                ] {
                    let long = id_in_version(registry, &format!("minecraft:{path}"));
                    assert!(long.is_some(), "{version} {registry} {path}");
                    for short in [path.to_owned(), format!(":{path}")] {
                        assert_eq!(id_in_version(registry, &short), long, "{version} {short}");
                        let table = static_registry(registry)
                            .or_else(|| synced_registry(registry))
                            .unwrap();
                        assert_eq!(
                            table.id_of(&short),
                            table.id_of(&format!("minecraft:{path}")),
                            "{version} {short}"
                        );
                    }
                }
                for bad in [
                    "Stone",
                    "minecraft:Stone",
                    "sto ne",
                    "",
                    "minecraft:",
                    "mod:thing",
                ] {
                    assert_eq!(
                        id_in_version("minecraft:item", bad),
                        None,
                        "{version} {bad}"
                    );
                }
            });
        }
        crate::game_data::with_version(crate::GameVersion::V26_3, || {
            assert_eq!(id_in_version("minecraft:item", "ice_ball"), None);
        });
        crate::game_data::with_version(crate::GameVersion::V26_4, || {
            assert!(id_in_version("minecraft:item", "ice_ball").is_some());
        });
    }
}
