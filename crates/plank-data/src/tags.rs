//! Tags sent to clients in the Update Tags packet.
//!
//! The same tables answer server-side questions that vanilla answers with a tag, for example
//! which blocks count for the motion-blocking heightmaps (`minecraft:blocks_motion_in_heightmap`).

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

pub use generated::NETWORK_TAGS;

/// Looks up a tag of a registry, e.g. `registry_tag("minecraft:block", "minecraft:leaves")`.
/// Names are full identifiers without `#`. Only tags sent to clients exist here.
pub fn registry_tag(registry: &str, tag: &str) -> Option<&'static Tag> {
    let tags = NETWORK_TAGS.iter().find(|r| r.registry == registry)?.tags;
    tags.binary_search_by(|t| t.name.cmp(tag))
        .ok()
        .map(|index| &tags[index])
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn registry_tag_lookup() {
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
}
