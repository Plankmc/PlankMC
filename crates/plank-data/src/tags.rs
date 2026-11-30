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

pub use generated::NETWORK_TAGS;

/// Looks up a tag of a registry, e.g. `registry_tag("minecraft:block", "minecraft:leaves")`.
/// Names are full identifiers without `#`. Only tags sent to clients exist here.
pub fn registry_tag(registry: &str, tag: &str) -> Option<&'static Tag> {
    thread_local! {
        /// The tags found so far, by registry and name: the rules ask for the same few tags
        /// every tick, and the search costs a few dozen string comparisons.
        static FOUND: RefCell<HashMap<(&'static str, &'static str), &'static Tag, BuildFx>> =
            RefCell::default();
    }
    FOUND.with(|found| {
        {
            let map = found.borrow();
            // The map is covariant in its keys: borrowed names look it up.
            let map: &HashMap<(&str, &str), &'static Tag, BuildFx> = &map;
            if let Some(hit) = map.get(&(registry, tag)) {
                return Some(*hit);
            }
        }
        let registry_tags = NETWORK_TAGS.iter().find(|r| r.registry == registry)?;
        let tags = registry_tags.tags;
        let hit = tags
            .binary_search_by(|t| t.name.cmp(tag))
            .ok()
            .map(|index| &tags[index])?;
        found
            .borrow_mut()
            .insert((registry_tags.registry, hit.name), hit);
        Some(hit)
    })
}

/// [`registry_tag`] for names fixed at compile time, cached by the names' addresses (a
/// `'static` string never changes, so its address and length stand for its contents): no
/// string is hashed or compared once a call site has asked. For the hottest tag checks of the
/// entity rules.
pub fn static_tag(registry: &'static str, tag: &'static str) -> Option<&'static Tag> {
    type Slot = std::cell::Cell<Option<([usize; 4], Option<&'static Tag>)>>;
    thread_local! {
        /// Direct-mapped by the tag name's address; a collision only costs a search.
        static SLOTS: [Slot; 64] = const { [const { std::cell::Cell::new(None) }; 64] };
    }
    let key = [
        registry.as_ptr() as usize,
        registry.len(),
        tag.as_ptr() as usize,
        tag.len(),
    ];
    let slot = ((key[2] >> 3) ^ (key[2] >> 9)) & 63;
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
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            let mut word = [0; 8];
            word.copy_from_slice(chunk);
            self.0 = (self.0.rotate_left(5) ^ u64::from_le_bytes(word)).wrapping_mul(SEED);
        }
        for &byte in chunks.remainder() {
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
