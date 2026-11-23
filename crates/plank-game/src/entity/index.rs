//! The spatial index (M10 design D6): per chunk, per section, an insertion-ordered list with
//! order-preserving removal, and Moonrise's query order.
//!
//! Queries iterate the candidate chunks from `(floor(minX) − 2) >> 4` to
//! `(floor(maxX) + 2) >> 4` (same for Z) by 32 × 32-chunk region (Z, then X), then chunk Z,
//! then chunk X, only chunks at FULL or later; sections from `floor(minY − 4) >> 4` to
//! `floor(maxY) >> 4` ascending; insertion order inside a section. The exact box test and the
//! predicate are the store's ([`super::store::EntityStore::query`]). Players are in the index
//! as proxy entries ([`IndexEntry::Player`]).
//!
//! W0 stub: one insertion-ordered list for the whole level (no sections, no regions), so the
//! candidates of a query are every entry in insertion order. ES (W1) ports the real order.

use plank_types::Vec3;

/// One entry of the index (D6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IndexEntry {
    /// A record of the store, by entity id.
    Entity(i32),
    /// A player proxy, by entity id.
    Player(i32),
}

impl IndexEntry {
    /// The entity id.
    pub const fn id(self) -> i32 {
        match self {
            Self::Entity(id) | Self::Player(id) => id,
        }
    }
}

/// The spatial index; see the module documentation.
#[derive(Debug, Clone, Default)]
pub struct EntityIndex {
    entries: Vec<(IndexEntry, Vec3)>,
}

impl EntityIndex {
    /// An empty index.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends `entry` at `pos` (its section's list end).
    pub fn insert(&mut self, entry: IndexEntry, pos: Vec3) {
        self.remove(entry);
        self.entries.push((entry, pos));
    }

    /// Removes `entry`, keeping the order of the others.
    pub fn remove(&mut self, entry: IndexEntry) {
        self.entries.retain(|(e, _)| *e != entry);
    }

    /// `entry` moved to `pos`: re-filed at its new section's list end when the section
    /// changed (W0 stub: the position is updated in place).
    pub fn moved(&mut self, entry: IndexEntry, pos: Vec3) {
        if let Some(slot) = self.entries.iter_mut().find(|(e, _)| *e == entry) {
            slot.1 = pos;
        }
    }

    /// Whether `entry` is indexed.
    pub fn contains(&self, entry: IndexEntry) -> bool {
        self.entries.iter().any(|(e, _)| *e == entry)
    }

    /// The candidates of a query over `aabb` in query order, before the exact box test.
    pub fn candidates(&self, aabb: &plank_data::shapes::Aabb) -> Vec<IndexEntry> {
        let _ = aabb;
        self.entries.iter().map(|(entry, _)| *entry).collect()
    }

    /// The number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the index is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}
