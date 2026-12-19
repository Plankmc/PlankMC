//! Tags sent to clients in the Update Tags packet.
//!
//! The same tables answer server-side questions that vanilla answers with a tag, for example
//! which blocks count for the motion-blocking heightmaps (`minecraft:blocks_motion_in_heightmap`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};

/// A tag: a name and the network ids of its (fully resolved) entries.
#[derive(Debug)]
pub struct Tag {
    /// Tag identifier without `#`, e.g. `minecraft:logs`.
    pub name: &'static str,
    /// Network ids of the entries, in vanilla order.
    pub ids: &'static [u32],
}

impl Tag {
    /// Whether the entry with network id `id` is in the tag.
    pub fn contains(&self, id: u32) -> bool {
        self.ids.contains(&id)
    }
}

/// All tags of one registry.
#[derive(Debug)]
pub struct RegistryTags {
    /// Registry identifier, e.g. `minecraft:block`.
    pub registry: &'static str,
    /// Tags of the registry, sorted by name.
    pub tags: &'static [Tag],
}

#[rustfmt::skip]
#[path = "generated/tags.rs"]
mod generated;

#[rustfmt::skip]
#[path = "generated/tags_26_3.rs"]
mod tags_26_3;

#[rustfmt::skip]
#[path = "generated/tags_26_4.rs"]
mod tags_26_4;

pub use generated::NETWORK_TAGS;
pub use generated::STRUCTURE_TAGS;

/// The structure tags of `version` (not sent to clients), e.g. `minecraft:on_treasure_maps`:
/// the exploration-map destinations.
pub fn structure_tags(version: crate::GameVersion) -> &'static [Tag] {
    match version {
        crate::GameVersion::V26_3 => tags_26_3::STRUCTURE_TAGS,
        crate::GameVersion::V26_4 => tags_26_4::STRUCTURE_TAGS,
    }
}

/// Looks up a structure tag in `version`'s structure tags.
pub fn structure_tag(version: crate::GameVersion, tag: &str) -> Option<&'static Tag> {
    structure_tags(version)
        .iter()
        .find(|known| known.name == tag)
}

/// The tags of `version`, with ids in that version's registry space.
pub fn network_tags(version: crate::GameVersion) -> &'static [RegistryTags] {
    match version {
        crate::GameVersion::V26_3 => tags_26_3::NETWORK_TAGS,
        crate::GameVersion::V26_4 => tags_26_4::NETWORK_TAGS,
    }
}

/// Whether the canonical tag tables of `version` can be built correctly now: the canonical
/// version needs no translation, every other version needs the synchronized translations
/// computed from both jars.
fn canonical_ready(version: crate::GameVersion) -> bool {
    version == crate::translation::canonical_version()
        || crate::translation::dynamic_translations().is_some()
}

/// The tags of `version`, with ids translated to the canonical id space (the engine's ids).
///
/// # Panics
/// Panics for a non-canonical `version` when the synchronized translations computed from
/// both official server jars have not been installed yet: the table would silently drop
/// the synchronized registries' tag ids.
pub fn canonical_network_tags(version: crate::GameVersion) -> &'static [RegistryTags] {
    static BUILT: [std::sync::OnceLock<&'static [RegistryTags]>; 2] =
        [std::sync::OnceLock::new(), std::sync::OnceLock::new()];
    let canonical = crate::translation::canonical_version();
    if version == canonical {
        return NETWORK_TAGS;
    }
    if !canonical_ready(version) {
        crate::registry::panic_not_installed(&format!(
            "the canonical network tags of {}",
            version.name()
        ));
    }
    let ready = match version {
        crate::GameVersion::V26_3 => &BUILT[0],
        crate::GameVersion::V26_4 => &BUILT[1],
    };
    ready.get_or_init(|| Box::leak(build_canonical_tags(version).into_boxed_slice()))
}

fn build_canonical_tags(version: crate::GameVersion) -> Vec<RegistryTags> {
    let canonical = crate::translation::canonical_version();
    network_tags(version)
        .iter()
        .map(|registry| {
            let tags: Vec<Tag> = registry
                .tags
                .iter()
                .map(|tag| {
                    let ids: Vec<u32> = tag
                        .ids
                        .iter()
                        .filter_map(|&id| {
                            let id = i32::try_from(id).ok()?;
                            let mapped = crate::translation::map_id(
                                registry.registry,
                                id,
                                version,
                                canonical,
                            )?;
                            u32::try_from(mapped).ok()
                        })
                        .collect();
                    Tag {
                        name: tag.name,
                        ids: Box::leak(ids.into_boxed_slice()),
                    }
                })
                .collect();
            RegistryTags {
                registry: registry.registry,
                tags: Box::leak(tags.into_boxed_slice()),
            }
        })
        .collect()
}

/// The tag `tag` of `registry` as `version` defines it (see [`network_tags`]).
pub fn registry_tag_for(
    version: crate::GameVersion,
    registry: &str,
    tag: &str,
) -> Option<&'static Tag> {
    let registry_tags = network_tags(version)
        .iter()
        .find(|r| r.registry == registry)?;
    let tags = registry_tags.tags;
    tags.binary_search_by(|t| t.name.cmp(tag))
        .ok()
        .map(|index| &tags[index])
}

/// The members of `version`'s tag, translated to the canonical id space.
///
/// Entries the canonical tables do not know are dropped: only an older/newer release's
/// content can be missing, and 26.3 content gating keeps it out of a running world.
pub fn canonical_tag_ids(
    version: crate::GameVersion,
    registry: &str,
    tag: &str,
) -> Option<Vec<u32>> {
    let tag = registry_tag_for(version, registry, tag)?;
    let canonical = crate::translation::canonical_version();
    Some(
        tag.ids
            .iter()
            .filter_map(|&id| {
                let id = i32::try_from(id).ok()?;
                let mapped = crate::translation::map_id(registry, id, version, canonical)?;
                u32::try_from(mapped).ok()
            })
            .collect(),
    )
}

/// Whether the canonical entry `id` is a member of `version`'s tag `tag`.
pub fn canonical_tag_contains(
    version: crate::GameVersion,
    registry: &str,
    tag: &str,
    id: u32,
) -> bool {
    let Some(tag) = registry_tag_for(version, registry, tag) else {
        return false;
    };
    let canonical = crate::translation::canonical_version();
    let Some(id) = i32::try_from(id)
        .ok()
        .and_then(|id| crate::translation::map_id(registry, id, canonical, version))
    else {
        return false;
    };
    u32::try_from(id).is_ok_and(|id| tag.contains(id))
}

/// Looks up a tag of a registry, e.g. `registry_tag("minecraft:block", "minecraft:leaves")`.
/// Names are full identifiers without `#`. Only tags sent to clients exist here.
///
/// The one registry asked for is translated on demand (and cached), so a built-in
/// registry is answered from the compiled-in tables alone, while a synchronized
/// registry's tag needs the translations computed from both official server jars and
/// panics until both releases are installed.
pub fn registry_tag(registry: &str, tag: &str) -> Option<&'static Tag> {
    thread_local! {
        /// The tags found so far, by version, registry and name: the rules ask for the same
        /// few tags every tick, and the search costs a few dozen string comparisons.
        static FOUND: RefCell<HashMap<(u8, &'static str, &'static str), &'static Tag, BuildFx>> =
            RefCell::default();
    }
    let version = crate::game_data::current();
    let version_key = match version {
        crate::GameVersion::V26_3 => 0,
        crate::GameVersion::V26_4 => 1,
    };
    FOUND.with(|found| {
        {
            let map = found.borrow();
            // The map is covariant in its keys: borrowed names look it up.
            let map: &HashMap<(u8, &str, &str), &'static Tag, BuildFx> = &map;
            if let Some(hit) = map.get(&(version_key, registry, tag)) {
                return Some(*hit);
            }
        }
        let registry_tags = network_tags(version)
            .iter()
            .find(|r| r.registry == registry)?;
        let version_tag = registry_tags
            .tags
            .binary_search_by(|t| t.name.cmp(tag))
            .ok()
            .map(|index| &registry_tags.tags[index])?;
        let canonical = crate::translation::canonical_version();
        let hit: &'static Tag = if version == canonical {
            version_tag
        } else {
            let ids: Vec<u32> = version_tag
                .ids
                .iter()
                .filter_map(|&id| {
                    let id = i32::try_from(id).ok()?;
                    let mapped = crate::translation::map_id(registry, id, version, canonical)?;
                    u32::try_from(mapped).ok()
                })
                .collect();
            Box::leak(Box::new(Tag {
                name: version_tag.name,
                ids: Box::leak(ids.into_boxed_slice()),
            }))
        };
        found
            .borrow_mut()
            .insert((version_key, registry_tags.registry, hit.name), hit);
        Some(hit)
    })
}

/// [`registry_tag`] for names fixed at compile time, cached by the names' addresses (a
/// `'static` string never changes, so its address and length stand for its contents): no
/// string is hashed or compared once a call site has asked. For the hottest tag checks of the
/// entity rules.
pub fn static_tag(registry: &'static str, tag: &'static str) -> Option<&'static Tag> {
    type Slot = std::cell::Cell<Option<([usize; 5], Option<&'static Tag>)>>;
    thread_local! {
        /// Direct-mapped by the tag name's address; a collision only costs a search.
        static SLOTS: [Slot; 64] = const { [const { std::cell::Cell::new(None) }; 64] };
    }
    let version = crate::game_data::current();
    let version_key = match version {
        crate::GameVersion::V26_3 => 0usize,
        crate::GameVersion::V26_4 => 1usize,
    };
    let key = [
        version_key,
        registry.as_ptr() as usize,
        registry.len(),
        tag.as_ptr() as usize,
        tag.len(),
    ];
    let slot = ((key[3] >> 3) ^ (key[3] >> 9) ^ version_key) & 63;
    SLOTS.with(|slots| {
        if let Some((at, found)) = slots[slot].get()
            && at == key
        {
            return found;
        }
        let found = registry_tag(registry, tag);
        slots[slot].set(Some((key, found)));
        found
    })
}

/// The hasher of [`registry_tag`]'s cache (rustc's `FxHasher` mix: fast on short strings).
#[derive(Default, Clone, Copy)]
struct BuildFx;

impl BuildHasher for BuildFx {
    type Hasher = Fx;

    fn build_hasher(&self) -> Fx {
        Fx(0)
    }
}

/// See [`BuildFx`].
struct Fx(u64);

impl Hasher for Fx {
    fn write(&mut self, bytes: &[u8]) {
        const SEED: u64 = 0x51_7c_c1_b7_27_22_0a_95;
        let (words, rest) = bytes.as_chunks::<8>();
        for word in words {
            self.0 = (self.0.rotate_left(5) ^ u64::from_le_bytes(*word)).wrapping_mul(SEED);
        }
        for &byte in rest {
            self.0 = (self.0.rotate_left(5) ^ u64::from(byte)).wrapping_mul(SEED);
        }
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Installs both releases' synchronized entry lists read from the official server jars
    /// into this copy of the crate (see the lang tests for why the install is local).
    fn install() {
        for version in crate::game_version::ALL {
            let release = plank_mojang::game_version(version.name()).expect("a listed release");
            let loaded = plank_mojang::testing::assets_for(release)
                .expect("official server jar")
                .registry_data()
                .expect("registry data");
            crate::registry::install_synced_registries(version, loaded.synced);
        }
    }

    #[test]
    fn sends_tags_for_static_and_synced_registries() {
        let names: Vec<&str> = NETWORK_TAGS.iter().map(|r| r.registry).collect();
        assert!(names.contains(&"minecraft:block"));
        assert!(names.contains(&"minecraft:worldgen/biome"));
        // Data-driven but not synchronized: never sent.
        assert!(!names.contains(&"minecraft:worldgen/structure"));
    }

    #[test]
    fn tags_are_sorted_for_binary_search() {
        for registry in NETWORK_TAGS {
            assert!(
                registry.tags.windows(2).all(|w| w[0].name < w[1].name),
                "{} tags are not sorted",
                registry.registry
            );
        }
    }

    #[test]
    fn every_tag_id_is_an_entry_of_its_registry() {
        install();
        for registry_tags in NETWORK_TAGS {
            let registry = crate::registry::static_registry(registry_tags.registry)
                .or_else(|| crate::registry::synced_registry(registry_tags.registry))
                .unwrap_or_else(|| panic!("{}: no registry", registry_tags.registry));
            for tag in registry_tags.tags {
                for &id in tag.ids {
                    assert!(
                        usize::try_from(id).is_ok_and(|id| id < registry.len()),
                        "{} #{}: id {id} is not an entry of the {} the tags were generated from",
                        registry_tags.registry,
                        tag.name,
                        registry.len()
                    );
                }
            }
        }
    }

    #[test]
    fn biome_tags_use_the_synced_biome_ids() {
        install();
        let biomes = crate::registry::synced_registry("minecraft:worldgen/biome").unwrap();
        let id = |name: &str| biomes.id_of(name).unwrap_or_else(|| panic!("{name}"));
        let tag = |name: &str| registry_tag("minecraft:worldgen/biome", name).unwrap();

        // The warm and cold variant tags name the oceans the variants are picked in; one
        // numbering means the name the tag lists and the id the registry assigns are the same.
        assert!(tag("minecraft:spawns_warm_variant_frogs").contains(id("minecraft:warm_ocean")));
        assert!(tag("minecraft:spawns_cold_variant_frogs").contains(id("minecraft:frozen_ocean")));
        let coral_nautilus = tag("minecraft:spawns_coral_variant_zombie_nautilus");
        assert_eq!(coral_nautilus.ids.len(), 1);
        assert_eq!(coral_nautilus.ids[0], id("minecraft:warm_ocean"));
        let warm_ruins = tag("minecraft:has_structure/ocean_ruin_warm");
        for ocean in [
            "minecraft:warm_ocean",
            "minecraft:lukewarm_ocean",
            "minecraft:deep_lukewarm_ocean",
        ] {
            assert!(warm_ruins.contains(id(ocean)), "{ocean}");
        }
        assert!(tag("minecraft:is_ocean").contains(id("minecraft:warm_ocean")));
        // Anchors around the reported off-by-one: `minecraft:sulfur_caves` sorts before
        // `minecraft:warm_ocean`, so a shifted numbering would move every tag id after it.
        assert_eq!(id("minecraft:sulfur_caves"), 55);
        assert_eq!(id("minecraft:warm_ocean"), 61);
        // The 26.3 numbers, from the 26.3 registry.
        let biomes_26_3 = crate::registry::synced_registry_for(
            crate::GameVersion::V26_3,
            "minecraft:worldgen/biome",
        )
        .unwrap();
        assert_eq!(biomes_26_3.id_of("minecraft:sulfur_caves"), Some(54));
        assert_eq!(biomes_26_3.id_of("minecraft:warm_ocean"), Some(60));
    }

    #[test]
    fn registry_tag_lookup() {
        install();
        let leaves = registry_tag("minecraft:block", "minecraft:leaves").unwrap();
        let oak_leaves = crate::blocks::block_index(
            crate::blocks::default_state("minecraft:oak_leaves").unwrap(),
        )
        .unwrap();
        assert!(leaves.contains(u32::try_from(oak_leaves).unwrap()));
        assert!(!leaves.contains(1)); // stone

        // The same tag name in another registry is a different tag.
        let item_leaves = registry_tag("minecraft:item", "minecraft:leaves").unwrap();
        assert!(!std::ptr::eq(leaves, item_leaves));

        assert!(registry_tag("minecraft:block", "minecraft:blocks_motion_in_heightmap").is_some());
        assert!(registry_tag("minecraft:block", "minecraft:nope").is_none());
        assert!(registry_tag("minecraft:nope", "minecraft:leaves").is_none());
        assert!(registry_tag("minecraft:block", "leaves").is_none());
    }

    /// The structure tags both versions carry (not sent to clients): the same 33 tag
    /// names, every id an index into that version's structures table, with the official
    /// members (the nested `dolphin_located` already resolved).
    #[test]
    fn structure_tags_match_the_official_lists_in_both_versions() {
        let expected_names = [
            "minecraft:abandoned_camp",
            "minecraft:cats_spawn_as_black",
            "minecraft:cats_spawn_in",
            "minecraft:dolphin_located",
            "minecraft:eye_of_ender_located",
            "minecraft:mineshaft",
            "minecraft:ocean_ruin",
            "minecraft:on_abandoned_camp_bamboo_jungle",
            "minecraft:on_abandoned_camp_birch_forest",
            "minecraft:on_abandoned_camp_cherry_grove",
            "minecraft:on_abandoned_camp_dappled_forest",
            "minecraft:on_abandoned_camp_flower_forest",
            "minecraft:on_abandoned_camp_pale_garden",
            "minecraft:on_abandoned_camp_swamp",
            "minecraft:on_abandoned_camp_windswept_forest",
            "minecraft:on_ancient_city_maps",
            "minecraft:on_buried_trial_chambers_maps",
            "minecraft:on_desert_pyramid_maps",
            "minecraft:on_desert_village_maps",
            "minecraft:on_jungle_pyramid_maps",
            "minecraft:on_mineshaft_maps",
            "minecraft:on_ocean_monument_maps",
            "minecraft:on_ocean_ruin_warm_maps",
            "minecraft:on_plains_village_maps",
            "minecraft:on_savanna_village_maps",
            "minecraft:on_snowy_village_maps",
            "minecraft:on_swamp_hut_maps",
            "minecraft:on_taiga_village_maps",
            "minecraft:on_treasure_maps",
            "minecraft:on_woodland_mansion_maps",
            "minecraft:ruined_portal",
            "minecraft:shipwreck",
            "minecraft:village",
        ];
        for version in [crate::GameVersion::V26_3, crate::GameVersion::V26_4] {
            let tags = structure_tags(version);
            let names: Vec<&str> = tags.iter().map(|tag| tag.name).collect();
            assert_eq!(names, expected_names, "{version}");
            assert!(tags.iter().all(|tag| !tag.ids.is_empty()), "{version}");
            let structures = crate::worldgen::tables(version).structures;
            let members = |name: &str| -> Vec<&'static str> {
                structure_tag(version, name)
                    .unwrap_or_else(|| panic!("{name} in {version}"))
                    .ids
                    .iter()
                    .map(|&index| structures.get(usize::try_from(index).unwrap()).unwrap().0)
                    .collect()
            };
            assert_eq!(
                members("minecraft:village"),
                [
                    "minecraft:village_plains",
                    "minecraft:village_desert",
                    "minecraft:village_savanna",
                    "minecraft:village_snowy",
                    "minecraft:village_taiga",
                ],
                "{version}"
            );
            assert_eq!(
                members("minecraft:on_treasure_maps"),
                ["minecraft:buried_treasure"],
                "{version}"
            );
            assert_eq!(
                members("minecraft:eye_of_ender_located"),
                ["minecraft:stronghold"],
                "{version}"
            );
            assert_eq!(
                members("minecraft:dolphin_located"),
                [
                    "minecraft:ocean_ruin_cold",
                    "minecraft:ocean_ruin_warm",
                    "minecraft:shipwreck",
                    "minecraft:shipwreck_beached",
                ],
                "{version}"
            );
            assert!(
                structure_tag(version, "minecraft:nope").is_none(),
                "{version}"
            );
        }
    }
}
