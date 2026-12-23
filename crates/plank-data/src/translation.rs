//! Name-keyed id translation between the 26.4 (canonical) and 26.3 id spaces (ADR 0030
//! amendment A1).
//!
//! The engine runs on the canonical 26.4 tables; a 26.3 session translates at the protocol
//! boundary. Every entry is matched by name, never by id, because an inserted registry entry
//! renumbers everything after it. A registry entry 26.3 does not have translates to `None`, and
//! content gating keeps it from ever being sent to a 26.3 client.
//!
//! The built-in registries' tables are generated from the committed data of both releases;
//! the synchronized registries' tables are computed at startup from the entry lists read
//! from both official server jars ([`dynamic_translations`]). Both are independent of which
//! version's tables are compiled in as canonical.

use crate::game_version::GameVersion;

/// The 26.3-only sound event that stands for silence (`minecraft:intentionally_empty`).
///
/// 26.4 dropped the entry: no sound is an empty optional there. A 26.3 session's id for it is
/// represented as the direct sound event with this location and no fixed range, and that
/// direct form is written back as the 26.3 registry id.
pub const SILENT_SOUND: &str = "minecraft:intentionally_empty";

/// One registry's id translation.
#[derive(Debug, Clone, Copy)]
pub struct RegistryTranslation {
    /// Registry identifier, e.g. `minecraft:block`.
    pub registry: &'static str,
    /// 26.4 id -> 26.3 id; `None` when 26.3 lacks the entry.
    pub to_26_3: &'static [Option<u32>],
    /// 26.3 id -> 26.4 id; `None` when 26.4 dropped the entry.
    pub from_26_3: &'static [Option<u32>],
    /// Entries only 26.4 has, by name.
    pub only_26_4: &'static [&'static str],
    /// Entries only 26.3 has, by name.
    pub only_26_3: &'static [&'static str],
}

impl RegistryTranslation {
    /// The 26.3 id of a canonical entry, `None` when 26.3 lacks it.
    pub fn to_26_3(&self, canonical: u32) -> Option<u32> {
        self.to_26_3
            .get(usize::try_from(canonical).ok()?)
            .copied()
            .flatten()
    }

    /// The canonical id of a 26.3 entry, `None` when 26.4 dropped it.
    pub fn from_26_3(&self, id: u32) -> Option<u32> {
        self.from_26_3
            .get(usize::try_from(id).ok()?)
            .copied()
            .flatten()
    }

    /// Whether a 26.3 client knows a canonical entry.
    pub fn has_26_3(&self, canonical: u32) -> bool {
        self.to_26_3(canonical).is_some()
    }
}

/// A 26.3-only registry entry and how a 26.3 session still gets it.
///
/// The canonical 26.4 tables may have dropped an entry (a registry moved, a concept became
/// data, two entries replaced one). In 26.3 mode the client must still receive exactly what
/// Paper 26.3 sends, so the adapter consults this table instead of translating to nothing.
#[derive(Debug)]
pub struct LegacyEntry {
    /// The 26.3 registry name.
    pub registry: &'static str,
    /// The 26.3 entry name.
    pub entry: &'static str,
    /// Canonical 26.4 entries that stand for it (empty when the concept has no canonical id).
    pub canonical: &'static [&'static str],
    /// What the adapter does for a 26.3 session.
    pub decision: &'static str,
}

/// Every 26.3-only entry with its decision (see [`RegistryTranslation::only_26_3`]).
pub static LEGACY: &[LegacyEntry] = &[
    // 26.4 renamed the Brigadier argument types under the `minecraft` namespace and split
    // `string` into word/greedy/quoted; the command tree sent to a 26.3 client keeps the old
    // names.
    LegacyEntry {
        registry: "minecraft:command_argument_type",
        entry: "brigadier:bool",
        canonical: &["minecraft:bool"],
        decision: "rename: a 26.3 session writes brigadier:bool",
    },
    LegacyEntry {
        registry: "minecraft:command_argument_type",
        entry: "brigadier:float",
        canonical: &["minecraft:float"],
        decision: "rename: a 26.3 session writes brigadier:float",
    },
    LegacyEntry {
        registry: "minecraft:command_argument_type",
        entry: "brigadier:double",
        canonical: &["minecraft:double"],
        decision: "rename: a 26.3 session writes brigadier:double",
    },
    LegacyEntry {
        registry: "minecraft:command_argument_type",
        entry: "brigadier:integer",
        canonical: &["minecraft:integer"],
        decision: "rename: a 26.3 session writes brigadier:integer",
    },
    LegacyEntry {
        registry: "minecraft:command_argument_type",
        entry: "brigadier:long",
        canonical: &["minecraft:long"],
        decision: "rename: a 26.3 session writes brigadier:long",
    },
    LegacyEntry {
        registry: "minecraft:command_argument_type",
        entry: "brigadier:string",
        canonical: &[
            "minecraft:word",
            "minecraft:greedy_string",
            "minecraft:quoted_string",
        ],
        decision: "merge: every 26.4 string argument is brigadier:string for a 26.3 session",
    },
    LegacyEntry {
        registry: "minecraft:command_argument_type",
        entry: "minecraft:resource_key",
        canonical: &["minecraft:resource"],
        decision: "rename: a 26.3 session writes resource_key",
    },
    LegacyEntry {
        registry: "minecraft:command_argument_type",
        entry: "minecraft:resource_or_tag_key",
        canonical: &["minecraft:resource_or_tag"],
        decision: "rename: a 26.3 session writes resource_or_tag_key",
    },
    // The command context split in two.
    LegacyEntry {
        registry: "minecraft:context_key_set",
        entry: "minecraft:command",
        canonical: &["minecraft:command_predicate", "minecraft:command_modifier"],
        decision: "merge: both 26.4 sets are minecraft:command for a 26.3 session",
    },
    // Fluid states carry a level; 26.4 has only the source entries.
    LegacyEntry {
        registry: "minecraft:fluid",
        entry: "minecraft:flowing_water",
        canonical: &["minecraft:water"],
        decision: "a water fluid state with level > 0 is flowing_water",
    },
    LegacyEntry {
        registry: "minecraft:fluid",
        entry: "minecraft:flowing_lava",
        canonical: &["minecraft:lava"],
        decision: "a lava fluid state with level > 0 is flowing_lava",
    },
    // The snowball particle became the item particle with a snowball stack.
    LegacyEntry {
        registry: "minecraft:particle_type",
        entry: "minecraft:item_snowball",
        canonical: &["minecraft:item"],
        decision: "the item particle carrying a snowball stack is item_snowball",
    },
    // The rule tests moved to their own registry with the same names.
    LegacyEntry {
        registry: "minecraft:rule_test",
        entry: "minecraft:all_of",
        canonical: &[],
        decision: "registry moved to rule_test_type; 26.3 registry data is sent verbatim",
    },
    LegacyEntry {
        registry: "minecraft:rule_test",
        entry: "minecraft:always_true",
        canonical: &[],
        decision: "registry moved to rule_test_type; 26.3 registry data is sent verbatim",
    },
    LegacyEntry {
        registry: "minecraft:rule_test",
        entry: "minecraft:any_of",
        canonical: &[],
        decision: "registry moved to rule_test_type; 26.3 registry data is sent verbatim",
    },
    LegacyEntry {
        registry: "minecraft:rule_test",
        entry: "minecraft:block_match",
        canonical: &[],
        decision: "registry moved to rule_test_type; 26.3 registry data is sent verbatim",
    },
    LegacyEntry {
        registry: "minecraft:rule_test",
        entry: "minecraft:blockstate_match",
        canonical: &[],
        decision: "registry moved to rule_test_type; 26.3 registry data is sent verbatim",
    },
    LegacyEntry {
        registry: "minecraft:rule_test",
        entry: "minecraft:not",
        canonical: &[],
        decision: "registry moved to rule_test_type; 26.3 registry data is sent verbatim",
    },
    LegacyEntry {
        registry: "minecraft:rule_test",
        entry: "minecraft:tag_match",
        canonical: &[],
        decision: "registry moved to rule_test_type; 26.3 registry data is sent verbatim",
    },
    LegacyEntry {
        registry: "minecraft:rule_test",
        entry: "minecraft:height_match",
        canonical: &[],
        decision: "registry moved to rule_test_type; 26.3 registry data is sent verbatim",
    },
    LegacyEntry {
        registry: "minecraft:rule_test",
        entry: "minecraft:random_block_match",
        canonical: &[],
        decision: "registry moved to rule_test_type; 26.3 registry data is sent verbatim",
    },
    LegacyEntry {
        registry: "minecraft:rule_test",
        entry: "minecraft:random_blockstate_match",
        canonical: &[],
        decision: "registry moved to rule_test_type; 26.3 registry data is sent verbatim",
    },
    // Silence no longer has a sound event; a 26.3 client knows the old one.
    LegacyEntry {
        registry: "minecraft:sound_event",
        entry: "minecraft:intentionally_empty",
        canonical: &[],
        decision: "no sound (an empty optional) is intentionally_empty for a 26.3 session",
    },
    // A density function was renamed.
    LegacyEntry {
        registry: "minecraft:worldgen/density_function_type",
        entry: "minecraft:interpolated",
        canonical: &["minecraft:upscale"],
        decision: "rename: upscale is interpolated for a 26.3 session",
    },
    // New worldgen types are gated, never translated: 26.3 mode uses 26.3 worldgen data.
    LegacyEntry {
        registry: "minecraft:worldgen/feature_type",
        entry: "minecraft:large_dripstone",
        canonical: &[],
        decision: "content-gated: 26.3 worldgen data is used in 26.3 mode, so it is never translated",
    },
];

/// One entity type's synched data slot translation (`set_entity_data`).
///
/// The wire format carries each value's serializer id and index, and the client assigns a value
/// to the accessor registered under that index, so a slot whose index moved must be remapped and
/// a slot the other version has no accessor for must be dropped (an unknown index is out of
/// bounds on the client, not ignored). Slots are matched by field name.
#[derive(Debug)]
pub struct EntityDataTranslation {
    /// Entity type registry name, e.g. `minecraft:zombie_villager`.
    pub entity: &'static str,
    /// 26.4 slot index -> 26.3 slot index; `None` when 26.3 has no such slot.
    pub to_26_3: &'static [Option<u8>],
    /// 26.3 slot index -> 26.4 slot index; `None` when 26.4 has no such slot.
    pub from_26_3: &'static [Option<u8>],
}

impl EntityDataTranslation {
    /// The slot index in the other version's layout of `index`, read from `from`'s layout.
    pub fn index(&self, from: GameVersion, index: u8) -> Option<u8> {
        let table = match from {
            GameVersion::V26_3 => self.from_26_3,
            GameVersion::V26_4 => self.to_26_3,
        };
        table.get(usize::from(index)).copied().flatten()
    }
}

/// The block state space of both versions, matched by block name and property values.
#[derive(Debug)]
pub struct StateTranslation {
    /// 26.4 state id -> 26.3 state id; `None` when 26.3 lacks the state.
    pub to_26_3: &'static [Option<u32>],
    /// 26.3 state id -> 26.4 state id.
    pub from_26_3: &'static [Option<u32>],
}

impl StateTranslation {
    /// The 26.3 state id of a canonical state, `None` when 26.3 lacks it.
    pub fn to_26_3(&self, canonical: u32) -> Option<u32> {
        self.to_26_3
            .get(usize::try_from(canonical).ok()?)
            .copied()
            .flatten()
    }

    /// The canonical state id of a 26.3 state.
    pub fn from_26_3(&self, id: u32) -> Option<u32> {
        self.from_26_3
            .get(usize::try_from(id).ok()?)
            .copied()
            .flatten()
    }
}

#[rustfmt::skip]
#[path = "generated/translations.rs"]
mod generated;

pub use generated::{BLOCK_STATES, ENTITY_DATA};

/// The built-in registries' id translations, generated from the committed tables.
use generated::REGISTRIES as STATIC_REGISTRIES;

/// Every registry's id translation: the built-in ones from the generated tables plus the
/// synchronized registries' computed from the entry lists read from both official server
/// jars ([`dynamic_translations`]), merged by registry name. Dereferences to that merged
/// slice, so the name keeps serving every translated registry as before; reading the
/// whole table before both releases are installed panics (see [`registries`]).
#[derive(Debug, Clone, Copy)]
pub struct Registries;

impl std::ops::Deref for Registries {
    type Target = [RegistryTranslation];

    fn deref(&self) -> &Self::Target {
        registries()
    }
}

impl IntoIterator for Registries {
    type Item = &'static RegistryTranslation;
    type IntoIter = std::slice::Iter<'static, RegistryTranslation>;

    fn into_iter(self) -> Self::IntoIter {
        registries().iter()
    }
}

impl IntoIterator for &Registries {
    type Item = &'static RegistryTranslation;
    type IntoIter = std::slice::Iter<'static, RegistryTranslation>;

    fn into_iter(self) -> Self::IntoIter {
        registries().iter()
    }
}

/// Every registry's id translation (see [`Registries`]).
pub static REGISTRIES: Registries = Registries;

/// The merged translation tables: the generated built-in ones plus the synchronized
/// registries' computed ones, sorted by registry name. The merged slice is built once,
/// after both releases' entry lists are in.
///
/// # Panics
/// Panics when the synchronized registries' entry lists of both releases have not been
/// installed yet: the merged table would silently lack every synchronized registry.
pub fn registries() -> &'static [RegistryTranslation] {
    static MERGED: std::sync::OnceLock<&'static [RegistryTranslation]> = std::sync::OnceLock::new();
    if let Some(merged) = MERGED.get() {
        return merged;
    }
    let Some(dynamic) = dynamic_translations() else {
        crate::registry::panic_not_installed("the registry id translations");
    };
    MERGED.get_or_init(|| {
        let mut all: Vec<RegistryTranslation> = STATIC_REGISTRIES.to_vec();
        all.extend(dynamic.iter().copied());
        all.sort_by(|a, b| a.registry.cmp(b.registry));
        Box::leak(all.into_boxed_slice())
    })
}

/// The id translations of the synchronized registries, computed from the entry lists read
/// from both official server jars once both are installed. Built on first use after both
/// versions are installed; before that there is nothing to build from.
static DYNAMIC_TRANSLATIONS: std::sync::OnceLock<Vec<RegistryTranslation>> =
    std::sync::OnceLock::new();

/// The synchronized registries' id translations between the two releases, computed from the
/// installed entry lists, or `None` until both versions' lists are installed. Only the
/// synchronized registries are computed: they are the dynamic registries whose translation
/// entries the code consults (the content gates and the item, tag and protocol translators
/// all look registries up by name among the built-in and the synchronized ones).
pub fn dynamic_translations() -> Option<&'static [RegistryTranslation]> {
    if let Some(translations) = DYNAMIC_TRANSLATIONS.get() {
        return Some(translations);
    }
    let older = crate::registry::installed_synced_registries(crate::GameVersion::V26_3)?;
    let newer = crate::registry::installed_synced_registries(crate::GameVersion::V26_4)?;
    Some(DYNAMIC_TRANSLATIONS.get_or_init(|| {
        let mut names: Vec<&'static str> =
            crate::registry::synced_registry_names(crate::GameVersion::V26_4).collect();
        for name in crate::registry::synced_registry_names(crate::GameVersion::V26_3) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        names
            .into_iter()
            .map(|name| {
                let newer_entries = newer
                    .iter()
                    .find(|registry| registry.name == name)
                    .map_or(&[][..], |registry| registry.entries);
                let older_entries = older
                    .iter()
                    .find(|registry| registry.name == name)
                    .map_or(&[][..], |registry| registry.entries);
                dynamic_translation(name, older_entries, newer_entries)
            })
            .collect()
    }))
}

/// One synchronized registry's name-keyed id translation, matched by entry name.
fn dynamic_translation(
    registry: &'static str,
    older: &[&'static str],
    newer: &[&'static str],
) -> RegistryTranslation {
    let newer_pos: std::collections::HashMap<&str, u32> = newer
        .iter()
        .enumerate()
        .filter_map(|(id, entry)| Some((*entry, u32::try_from(id).ok()?)))
        .collect();
    let older_pos: std::collections::HashMap<&str, u32> = older
        .iter()
        .enumerate()
        .filter_map(|(id, entry)| Some((*entry, u32::try_from(id).ok()?)))
        .collect();
    let to_26_3: Vec<Option<u32>> = newer
        .iter()
        .map(|entry| older_pos.get(entry).copied())
        .collect();
    let from_26_3: Vec<Option<u32>> = older
        .iter()
        .map(|entry| newer_pos.get(entry).copied())
        .collect();
    let only_26_4: Vec<&'static str> = newer
        .iter()
        .filter(|entry| !older_pos.contains_key(*entry))
        .copied()
        .collect();
    let only_26_3: Vec<&'static str> = older
        .iter()
        .filter(|entry| !newer_pos.contains_key(*entry))
        .copied()
        .collect();
    RegistryTranslation {
        registry,
        to_26_3: Box::leak(to_26_3.into_boxed_slice()),
        from_26_3: Box::leak(from_26_3.into_boxed_slice()),
        only_26_4: Box::leak(only_26_4.into_boxed_slice()),
        only_26_3: Box::leak(only_26_3.into_boxed_slice()),
    }
}

/// The translation of registry `name`, e.g. `minecraft:block`. A built-in registry is
/// answered from the compiled-in tables; a synchronized registry's translation is
/// computed from the entry lists read from both official server jars, and reading it
/// before both releases are installed panics. A registry with no translation table in
/// either set has none.
pub fn registry(name: &str) -> Option<&'static RegistryTranslation> {
    if let Some(table) = STATIC_REGISTRIES
        .iter()
        .find(|registry| registry.registry == name)
    {
        return Some(table);
    }
    if crate::registry::synced_registry_names(GameVersion::V26_4).any(|synced| synced == name) {
        let dynamic = dynamic_translations().unwrap_or_else(|| {
            crate::registry::panic_not_installed("the registry id translations")
        });
        return dynamic.iter().find(|registry| registry.registry == name);
    }
    None
}

/// The synched data slot translation of entity type `name`, e.g. `minecraft:zombie_villager`.
pub fn entity_data(name: &str) -> Option<&'static EntityDataTranslation> {
    ENTITY_DATA.iter().find(|entity| entity.entity == name)
}

/// The version whose tables are compiled in as canonical.
#[allow(
    clippy::expect_used,
    reason = "the generated version name is always a supported release"
)]
fn compiled_in() -> GameVersion {
    GameVersion::parse(crate::version::NAME)
        .expect("the compiled-in version name is a supported release")
}

/// The version whose tables are compiled in as canonical.
pub fn canonical_version() -> GameVersion {
    compiled_in()
}

/// The compiled-in registry `name` (built-in or synchronized).
fn compiled_registry(name: &str) -> Option<&'static crate::Registry> {
    crate::registry::static_registry(name).or_else(|| crate::registry::synced_registry(name))
}

/// The name of entry `id` of `registry` in `version`.
///
/// The compiled-in registry names its own ids directly; for the other version the translation
/// table answers (shared entries take the name of their counterpart in the other version,
/// entries only that version has come from its `only_*` list, which is in id order).
pub fn entry_name(registry: &str, version: GameVersion, id: i32) -> Option<&'static str> {
    let id = usize::try_from(id).ok()?;
    if version == compiled_in() {
        return compiled_registry(registry)?.entry(u32::try_from(id).ok()?);
    }
    let other = if version == GameVersion::V26_3 {
        GameVersion::V26_4
    } else {
        GameVersion::V26_3
    };
    // No translation table means the registry did not change between the releases.
    let Some(table) = self::registry(registry) else {
        return compiled_registry(registry)?.entry(u32::try_from(id).ok()?);
    };
    let (entries, only) = if version == GameVersion::V26_3 {
        (table.from_26_3, table.only_26_3)
    } else {
        (table.to_26_3, table.only_26_4)
    };
    if let Some(counterpart) = entries.get(id)? {
        return entry_name(registry, other, i32::try_from(*counterpart).ok()?);
    }
    let position = entries[..id].iter().filter(|entry| entry.is_none()).count();
    only.get(position).copied()
}

/// The id of registry entry `name` in `version` (the inverse of [`entry_name`]).
pub fn entry_id(registry: &str, version: GameVersion, name: &str) -> Option<i32> {
    if version == compiled_in() {
        return compiled_registry(registry)?
            .id_of(name)
            .and_then(|id| i32::try_from(id).ok());
    }
    let other = if version == GameVersion::V26_3 {
        GameVersion::V26_4
    } else {
        GameVersion::V26_3
    };
    // No translation table means the registry did not change between the releases.
    let Some(table) = self::registry(registry) else {
        return compiled_registry(registry)?
            .id_of(name)
            .and_then(|id| i32::try_from(id).ok());
    };
    if let Some(counterpart) = entry_id(registry, other, name) {
        let counterpart = u32::try_from(counterpart).ok()?;
        let mapped = if version == GameVersion::V26_3 {
            table.to_26_3(counterpart)
        } else {
            table.from_26_3(counterpart)
        };
        if let Some(mapped) = mapped {
            return i32::try_from(mapped).ok();
        }
    }
    let (position, entries) = if version == GameVersion::V26_3 {
        (
            table.only_26_3.iter().position(|entry| *entry == name)?,
            &table.from_26_3,
        )
    } else {
        (
            table.only_26_4.iter().position(|entry| *entry == name)?,
            &table.to_26_3,
        )
    };
    entries
        .iter()
        .enumerate()
        .filter(|(_, counterpart)| counterpart.is_none())
        .nth(position)
        .map(|(id, _)| i32::try_from(id).unwrap_or(i32::MAX))
}

/// Maps registry entry `id` from `from`'s id space to `to`'s, by name.
///
/// The generated tables hold the answer by id, so this is an index lookup: the decoders ask
/// it for every item stack, and the tag tables for every member of every tag.
pub fn map_id(registry: &str, id: i32, from: GameVersion, to: GameVersion) -> Option<i32> {
    if from == to {
        return Some(id);
    }
    // No translation table means the registry did not change between the releases.
    let Some(table) = self::registry(registry) else {
        let known = compiled_registry(registry)?.entry(u32::try_from(id).ok()?);
        return known.map(|_| id);
    };
    let id = u32::try_from(id).ok()?;
    let mapped = if to == GameVersion::V26_3 {
        table.to_26_3(id)
    } else {
        table.from_26_3(id)
    };
    mapped.and_then(|id| i32::try_from(id).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Installs both releases' synchronized entry lists read from the official server jars
    /// into this copy of the crate (see the lang tests for why the install is local).
    fn install() {
        for version in crate::game_version::ALL {
            let release =
                plank_mojang::game_version(version.release_name()).expect("a listed release");
            let loaded = plank_mojang::testing::assets_for(release)
                .expect("official server jar")
                .registry_data()
                .expect("registry data");
            crate::registry::install_synced_registries(version, loaded.synced);
        }
    }

    /// A name 26.3 still has translates both ways to the same entry.
    #[test]
    fn every_shared_registry_name_round_trips() {
        install();
        for registry in REGISTRIES {
            for (canonical, old) in registry.to_26_3.iter().enumerate() {
                let Some(old) = old else { continue };
                assert_eq!(
                    registry.from_26_3(*old),
                    Some(u32::try_from(canonical).unwrap()),
                    "{}",
                    registry.registry
                );
            }
            for (old, canonical) in registry.from_26_3.iter().enumerate() {
                let Some(canonical) = canonical else { continue };
                assert_eq!(
                    registry.to_26_3(*canonical),
                    Some(u32::try_from(old).unwrap()),
                    "{}",
                    registry.registry
                );
            }
        }
    }

    /// The index lookup of [`map_id`] and the names of [`entry_name`] agree with each
    /// version's own registry, entry by entry and one past the end.
    #[test]
    fn ids_map_like_the_names_in_each_versions_own_registry() {
        install();
        let own = |version, name: &str| {
            crate::registry::static_registry_for(version, name)
                .or_else(|| crate::registry::synced_registry_for(version, name))
        };
        let mut checked = 0;
        for (from, to) in [
            (GameVersion::V26_3, GameVersion::V26_4),
            (GameVersion::V26_4, GameVersion::V26_3),
        ] {
            for table in REGISTRIES {
                let name = table.registry;
                let (Some(source), Some(target)) = (own(from, name), own(to, name)) else {
                    continue;
                };
                let end = i32::try_from(source.entries.len()).unwrap();
                for (id, entry) in (0..end).zip(source.entries) {
                    assert_eq!(entry_name(name, from, id), Some(*entry), "{name} {id}");
                    let expected = target.id_of(entry).map(|id| i32::try_from(id).unwrap());
                    assert_eq!(map_id(name, id, from, to), expected, "{name} {entry}");
                    checked += 1;
                }
                assert_eq!(entry_name(name, from, end), None, "{name}");
                assert_eq!(map_id(name, end, from, to), None, "{name}");
                assert_eq!(map_id(name, -1, from, to), None, "{name}");
            }
        }
        assert!(checked > 5000, "{checked} entries");
    }

    #[test]
    fn only_lists_match_the_maps() {
        install();
        for registry in REGISTRIES {
            let only_26_4 = registry
                .to_26_3
                .iter()
                .filter(|entry| entry.is_none())
                .count();
            assert_eq!(only_26_4, registry.only_26_4.len(), "{}", registry.registry);
            let only_26_3 = registry
                .from_26_3
                .iter()
                .filter(|entry| entry.is_none())
                .count();
            assert_eq!(only_26_3, registry.only_26_3.len(), "{}", registry.registry);
        }
    }

    /// Every entry 26.3 has and 26.4 dropped has an explicit adapter decision.
    #[test]
    fn every_only_26_3_entry_has_a_decision() {
        install();
        let expected: usize = REGISTRIES
            .iter()
            .map(|registry| registry.only_26_3.len())
            .sum();
        assert_eq!(LEGACY.len(), expected);
        for registry in REGISTRIES {
            for entry in registry.only_26_3 {
                assert!(
                    LEGACY.iter().any(
                        |legacy| legacy.registry == registry.registry && legacy.entry == *entry
                    ),
                    "{} {entry} has no decision",
                    registry.registry
                );
            }
        }
    }

    #[test]
    fn registries_cover_both_data_trees() {
        install();
        let blocks = registry("minecraft:block").unwrap();
        assert!(blocks.only_26_4.contains(&"minecraft:icicle"));
        let items = registry("minecraft:item").unwrap();
        assert!(items.only_26_4.contains(&"minecraft:ice_ball"));
        // A synchronized data-driven registry is translated too.
        assert!(registry("minecraft:worldgen/biome").is_some());
        // Entries are u32 ids, not names, so a lookup outside the table is None.
        assert_eq!(blocks.to_26_3(u32::MAX), None);
        assert_eq!(blocks.from_26_3(u32::MAX), None);
    }

    /// Only the synchronized registries' translations are computed from the jars: the
    /// content gates, the item and tag translators and the protocol translator look
    /// registries up by name among the built-in and the synchronized ones, and no code
    /// consults the remaining data-driven registries' id translations (their entries are
    /// read by name in each version's own tables). This pins that list: a registry added
    /// here or dropped there fails the test and wants the audit redone.
    #[test]
    fn only_synchronized_dynamic_registries_have_computed_translations() {
        install();
        let dynamic = dynamic_translations().expect("both releases installed");
        let names: Vec<&str> = dynamic.iter().map(|table| table.registry).collect();
        let expected: Vec<&str> =
            crate::registry::synced_registry_names(GameVersion::V26_4).collect();
        assert_eq!(names, expected);
        for name in [
            "minecraft:context_float_provider",
            "minecraft:context_int_provider",
            "minecraft:enchantment_provider",
            "minecraft:trade_set",
            "minecraft:trial_spawner",
            "minecraft:villager_trade",
            "minecraft:worldgen/carver",
            "minecraft:worldgen/density_function",
            "minecraft:worldgen/feature",
            "minecraft:worldgen/flat_level_generator_preset",
            "minecraft:worldgen/material_condition",
            "minecraft:worldgen/material_rule",
            "minecraft:worldgen/multi_noise_biome_source_parameter_list",
            "minecraft:worldgen/noise",
            "minecraft:worldgen/noise_settings",
            "minecraft:worldgen/placed_feature",
            "minecraft:worldgen/processor_list",
            "minecraft:worldgen/structure",
            "minecraft:worldgen/structure_set",
            "minecraft:worldgen/template_pool",
            "minecraft:worldgen/world_preset",
        ] {
            assert!(registry(name).is_none(), "{name} has no translation table");
        }
    }

    /// A block state 26.3 still has maps both ways to the same state; a 26.4 state with a
    /// property 26.3 lacks maps to the state of its shared properties.
    #[test]
    fn every_shared_block_state_round_trips() {
        for (old, canonical) in BLOCK_STATES.from_26_3.iter().enumerate() {
            let Some(canonical) = canonical else { continue };
            assert_eq!(
                BLOCK_STATES.to_26_3(*canonical),
                Some(u32::try_from(old).unwrap()),
                "26.3 state {old}"
            );
        }
        for (canonical, old) in BLOCK_STATES.to_26_3.iter().enumerate() {
            let Some(old) = old else { continue };
            assert!(BLOCK_STATES.from_26_3(*old).is_some(), "state {canonical}");
        }
    }

    #[test]
    fn block_state_space_grew_and_air_is_shared() {
        assert!(BLOCK_STATES.to_26_3.len() > BLOCK_STATES.from_26_3.len());
        assert!(BLOCK_STATES.to_26_3.contains(&None));
        // Air is state 0 in both versions.
        assert_eq!(BLOCK_STATES.to_26_3(0), Some(0));
        assert_eq!(BLOCK_STATES.from_26_3(0), Some(0));
    }

    /// A slot both versions have maps both ways to the same slot.
    #[test]
    fn every_shared_entity_data_slot_round_trips() {
        for entity in ENTITY_DATA {
            for (new, old) in entity.to_26_3.iter().enumerate() {
                let Some(old) = old else { continue };
                assert_eq!(
                    entity.from_26_3.get(usize::from(*old)).copied().flatten(),
                    Some(u8::try_from(new).unwrap()),
                    "{}",
                    entity.entity
                );
            }
            for (old, new) in entity.from_26_3.iter().enumerate() {
                let Some(new) = new else { continue };
                assert_eq!(
                    entity.to_26_3.get(usize::from(*new)).copied().flatten(),
                    Some(u8::try_from(old).unwrap()),
                    "{}",
                    entity.entity
                );
            }
        }
    }

    /// 26.4 inserted a zombie slot, so the zombie villager's slots moved by one; every other
    /// entity type kept its indices.
    #[test]
    fn entity_data_shift_is_the_zombie_villager() {
        let villager = entity_data("minecraft:zombie_villager").unwrap();
        // DATA_FROSTBITE_CONVERSION_ID has no 26.3 accessor.
        assert_eq!(villager.index(GameVersion::V26_4, 19), None);
        assert_eq!(villager.index(GameVersion::V26_4, 20), Some(19));
        assert_eq!(villager.index(GameVersion::V26_4, 21), Some(20));
        assert_eq!(villager.index(GameVersion::V26_4, 22), Some(21));
        assert_eq!(villager.index(GameVersion::V26_3, 19), Some(20));
        assert_eq!(villager.index(GameVersion::V26_3, 20), Some(21));
        assert_eq!(villager.index(GameVersion::V26_3, 21), Some(22));

        let zombie = entity_data("minecraft:zombie").unwrap();
        assert_eq!(zombie.index(GameVersion::V26_4, 19), None);
        assert_eq!(zombie.index(GameVersion::V26_4, 18), Some(18));

        for entity in ENTITY_DATA {
            if entity.entity == "minecraft:zombie_villager" {
                continue;
            }
            for (new, old) in entity.to_26_3.iter().enumerate() {
                if let Some(old) = old {
                    assert_eq!(usize::from(*old), new, "{}", entity.entity);
                }
            }
        }

        // Every entity type of the registry has a table.
        let registry = crate::registry::static_registry("minecraft:entity_type").unwrap();
        for id in 0..registry.len() {
            let name = registry.entry(u32::try_from(id).unwrap()).unwrap();
            assert!(entity_data(name).is_some(), "{name}");
        }
    }
}
