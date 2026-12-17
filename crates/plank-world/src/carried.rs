//! Chunk data Plank does not simulate but must keep (D5, R18, R19).

use std::collections::BTreeMap;
use std::sync::Arc;

use plank_nbt::{Compound, Tag};

/// Positions a proto chunk must revisit after feature placement, grouped by section from the
/// bottom of the dimension.
///
/// Each position uses vanilla's packed layout: local `x` in bits 0–3, local `y` in bits 4–7,
/// and local `z` in bits 8–11.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostProcessing {
    sections: Vec<Vec<u16>>,
}

impl PostProcessing {
    /// Empty post-processing lists for `section_count` chunk sections.
    pub fn new(section_count: usize) -> Self {
        Self {
            sections: vec![Vec::new(); section_count],
        }
    }

    /// Lists from stored sections, bottom first (the chunk codec).
    pub fn from_sections(sections: Vec<Vec<u16>>) -> Self {
        Self { sections }
    }

    /// Whether no position is marked.
    pub fn is_empty(&self) -> bool {
        self.sections.iter().all(Vec::is_empty)
    }

    /// Packed positions in `section`, or `None` when it is outside the dimension.
    pub fn section(&self, section: usize) -> Option<&[u16]> {
        self.sections.get(section).map(Vec::as_slice)
    }

    /// All section lists, from the bottom of the dimension.
    pub fn sections(&self) -> &[Vec<u16>] {
        &self.sections
    }

    pub(crate) fn mark(&mut self, section: usize, x: usize, y: i32, z: usize) {
        let Some(positions) = self.sections.get_mut(section) else {
            return;
        };
        let local_y = usize::try_from(y.rem_euclid(16)).unwrap_or_default();
        let packed = (x & 15) | (local_y << 4) | ((z & 15) << 8);
        positions.push(u16::try_from(packed).unwrap_or_default());
    }
}

/// Chunk NBT keys Plank does not own, kept verbatim and in order so a save writes them back
/// unchanged: block and fluid ticks, structures, post-processing lists, upgrade data, plugin
/// data and anything unknown (R18). Per section, the unknown section keys, by section `Y`.
///
/// The compounds are shared (`Arc`), so cloning a chunk for a save copies no NBT.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CarriedData {
    root: Arc<Compound>,
    sections: Arc<BTreeMap<i32, Compound>>,
}

impl CarriedData {
    /// Carried root keys and carried section keys by section `Y`. Sections without keys are
    /// not stored.
    pub fn new(root: Compound, mut sections: BTreeMap<i32, Compound>) -> Self {
        sections.retain(|_, keys| !keys.is_empty());
        Self {
            root: Arc::new(root),
            sections: Arc::new(sections),
        }
    }

    /// Carried root keys, in disk order.
    pub fn root(&self) -> &Compound {
        &self.root
    }

    /// Carried keys of the section with `Y == y`, in disk order.
    pub fn section(&self, y: i32) -> Option<&Compound> {
        self.sections.get(&y)
    }

    /// Every section with carried keys, bottom first.
    pub fn sections(&self) -> impl Iterator<Item = (i32, &Compound)> {
        self.sections.iter().map(|(&y, keys)| (y, keys))
    }

    /// Whether nothing is carried.
    pub fn is_empty(&self) -> bool {
        self.root.is_empty() && self.sections.is_empty()
    }

    /// The root keys, unshared on first write.
    pub(crate) fn root_mut(&mut self) -> &mut Compound {
        Arc::make_mut(&mut self.root)
    }

    /// Removes a carried root key, unsharing on first write (a pending upgrade that ran
    /// drops the keys it finished).
    pub fn remove_root(&mut self, key: &str) -> Option<Tag> {
        Arc::make_mut(&mut self.root).remove(key)
    }

    /// Inserts or replaces one carried root key, unsharing on first write (the 26.4 retrogen
    /// rewrites the stored status when its biomes step ran). Returns the old value.
    pub fn insert_root(&mut self, key: &str, value: impl Into<Tag>) -> Option<Tag> {
        let root = Arc::make_mut(&mut self.root);
        let old = root.get(key).cloned();
        root.insert(key, value);
        old
    }

    /// The carried keys of section `y`, mutable: an empty compound is dropped.
    pub fn section_mut(&mut self, y: i32) -> Option<&mut Compound> {
        let sections = Arc::make_mut(&mut self.sections);
        let keys = sections.get_mut(&y)?;
        Some(keys)
    }

    /// Drops the carried keys of section `y` once they are empty.
    pub fn drop_empty_section(&mut self, y: i32) {
        let sections = Arc::make_mut(&mut self.sections);
        if sections.get(&y).is_some_and(Compound::is_empty) {
            sections.remove(&y);
        }
    }
}

/// What a stored chunk that never finished generating (a proto chunk) passes on to the chunk
/// that replaces it (R19).
///
/// Plank does not resume a proto chunk's generation: it replaces the chunk with its own
/// terrain. Of what vanilla's proto-to-full promotion copies (V `LevelChunk.java:135,155-156`),
/// the replacement keeps the parts that are not terrain: the inhabited time and the structure
/// starts and references, which neighbouring protos look up through their `References`.
/// Everything else in the proto (sections, light, block entities, entities, ticks, `_WG`
/// heightmaps and so on) belongs to the replaced terrain and is dropped.
#[derive(Debug, Clone, PartialEq)]
pub struct ProtoCarry {
    /// The stored generation status, as written on disk (for example
    /// `minecraft:structure_starts`).
    pub status: String,
    /// The proto chunk's `InhabitedTime`, in ticks.
    pub inhabited_time: i64,
    /// Root keys the replacement adopts verbatim, in disk order: `structures` and
    /// `ChunkBukkitValues`, each only when present.
    pub keep: Compound,
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_nbt::Tag;

    #[test]
    fn carried_data_keeps_order_and_drops_empty_sections() {
        let root = Compound::new()
            .with("block_ticks", Tag::List(Vec::new()))
            .with("zzz_unknown", 1i32)
            .with("PostProcessing", Tag::List(Vec::new()));
        let mut sections = BTreeMap::new();
        sections.insert(3, Compound::new().with("custom", "x"));
        sections.insert(-4, Compound::new());
        let carried = CarriedData::new(root, sections);
        let keys: Vec<&str> = carried.root().iter().map(|(k, _)| k).collect();
        assert_eq!(keys, ["block_ticks", "zzz_unknown", "PostProcessing"]);
        assert!(carried.section(3).is_some());
        assert!(carried.section(-4).is_none());
        assert_eq!(carried.sections().map(|(y, _)| y).collect::<Vec<_>>(), [3]);
        assert!(!carried.is_empty());
        assert!(CarriedData::default().is_empty());
        assert!(CarriedData::new(Compound::new(), BTreeMap::new()).is_empty());
    }

    #[test]
    fn root_mut_unshares_clones() {
        let original = CarriedData::new(Compound::new().with("a", 1i32), BTreeMap::new());
        let mut copy = original.clone();
        assert!(Arc::ptr_eq(&original.root, &copy.root));
        copy.root_mut().insert("b", 2i32);
        assert!(!Arc::ptr_eq(&original.root, &copy.root));
        assert_eq!(original.root().len(), 1);
        assert_eq!(copy.root().len(), 2);
    }

    #[test]
    fn proto_carry_holds_kept_keys_in_order() {
        let structures = Compound::new()
            .with("starts", Compound::new())
            .with("References", Compound::new());
        let bukkit = Compound::new().with("plugin:key", "value");
        let carry = ProtoCarry {
            status: "minecraft:structure_starts".to_owned(),
            inhabited_time: 1200,
            keep: Compound::new()
                .with("structures", structures.clone())
                .with("ChunkBukkitValues", bukkit),
        };
        let keys: Vec<&str> = carry.keep.iter().map(|(key, _)| key).collect();
        assert_eq!(keys, ["structures", "ChunkBukkitValues"]);
        assert_eq!(
            carry.keep.get("structures"),
            Some(&Tag::Compound(structures))
        );

        let copy = carry.clone();
        assert_eq!(copy, carry);
        let older = ProtoCarry {
            inhabited_time: 0,
            ..carry.clone()
        };
        assert_ne!(older, carry);
        let without_keys = ProtoCarry {
            keep: Compound::new(),
            ..carry.clone()
        };
        assert_ne!(without_keys, carry);
    }
}
