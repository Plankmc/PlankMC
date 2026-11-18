//! Entity chunks exchanged with storage (`entities/r.X.Z.mca`, ADR 0010, M7 design D27).
//!
//! Storage reads a chunk's entity slot in the same job as its terrain and delivers it with the
//! terrain in [`IoCompletion::ChunkLoaded`](crate::IoCompletion::ChunkLoaded), whether the
//! terrain came from disk or will come from the generator: a terrain slot can be empty while
//! its entity slot holds data.
//!
//! Entities stay raw NBT at this boundary. The application decides which ones it simulates
//! (`minecraft:item` with a decodable `Item`, D27) and keeps every other one opaque, in disk
//! order; storage never interprets an entity.
//!
//! The rules the application follows when it saves (ADR 0010):
//!
//! * only a chunk whose entity slot was loaded as [`EntityLoadResult::Missing`] or
//!   [`EntityLoadResult::Loaded`] is ever saved; a `Refused` or `Corrupt` slot never is
//!   (storage refuses such saves too);
//! * opaque entities are handed back as they were loaded, in their order, with new entities
//!   appended;
//! * a chunk whose list became empty is saved once with an empty list, which clears the slot
//!   (and never creates a region file); later empty saves are not sent.

use std::sync::Arc;

use plank_nbt::Compound;

/// The outcome of reading one chunk's entity slot.
#[derive(Debug, Clone, PartialEq)]
pub enum EntityLoadResult {
    /// Nothing is stored (no region file, or an empty slot): the chunk has no entities, and a
    /// save may create the record.
    Missing,
    /// The stored entity chunk.
    Loaded(Box<StoredEntities>),
    /// The record was saved by a version Plank does not read (its `DataVersion`, if any). It is
    /// never overwritten this session.
    Refused {
        /// The stored `DataVersion`, `None` when absent.
        data_version: Option<i32>,
    },
    /// The record is unreadable: damaged data, or an I/O error while reading it (reported as
    /// `"I/O: ..."`). It is never overwritten this session.
    Corrupt {
        /// Why the record could not be read.
        reason: String,
    },
}

impl EntityLoadResult {
    /// Whether the slot may be written this session (`Missing` or `Loaded`).
    pub const fn is_writable(&self) -> bool {
        matches!(self, Self::Missing | Self::Loaded(_))
    }

    /// The loaded entities, in disk order (none unless `Loaded`).
    pub fn entities(&self) -> &[Compound] {
        match self {
            Self::Loaded(stored) => &stored.entities,
            _ => &[],
        }
    }
}

/// A stored entity chunk (`{DataVersion, Position, Entities}` plus anything else stored).
#[derive(Debug, Clone, PartialEq)]
pub struct StoredEntities {
    /// The elements of `Entities`, verbatim and in disk order. Elements that are not compounds
    /// are skipped, as vanilla's loader skips them.
    pub entities: Vec<Compound>,
    /// The whole stored root with `Entities` emptied (the key keeps its place); opaque to the
    /// application and handed back in [`EntitySave::raw`], so keys Plank does not own survive
    /// and an unchanged list is written back byte for byte.
    pub raw: Arc<Compound>,
}

/// An entity chunk handed to storage
/// ([`WorldStorage::save_entities`](crate::WorldStorage::save_entities)).
#[derive(Debug, Clone, PartialEq)]
pub struct EntitySave {
    /// The entities to store, in order: the opaque ones as loaded, then the ones Plank
    /// simulates, then new ones. An empty list clears the slot (ADR 0010: one clear).
    pub entities: Vec<Compound>,
    /// The loaded root ([`StoredEntities::raw`]); `None` when the slot was empty. Storage
    /// writes `DataVersion`, `Position` and `Entities` into it and keeps every other key.
    pub raw: Option<Arc<Compound>>,
}

impl EntitySave {
    /// A save that clears the slot.
    pub const fn clear() -> Self {
        Self {
            entities: Vec::new(),
            raw: None,
        }
    }

    /// Whether this save clears the slot (its list is empty).
    pub const fn clears(&self) -> bool {
        self.entities.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_readable_slots_are_writable() {
        let stored = StoredEntities {
            entities: vec![Compound::new().with("id", "minecraft:item")],
            raw: Arc::new(Compound::new()),
        };
        let loaded = EntityLoadResult::Loaded(Box::new(stored));
        assert!(loaded.is_writable());
        assert_eq!(loaded.entities().len(), 1);
        assert!(EntityLoadResult::Missing.is_writable());
        assert!(EntityLoadResult::Missing.entities().is_empty());
        assert!(
            !EntityLoadResult::Refused {
                data_version: Some(1)
            }
            .is_writable()
        );
        assert!(
            !EntityLoadResult::Corrupt {
                reason: "bad".into()
            }
            .is_writable()
        );
    }

    #[test]
    fn an_empty_save_clears() {
        assert!(EntitySave::clear().clears());
        let save = EntitySave {
            entities: vec![Compound::new()],
            raw: None,
        };
        assert!(!save.clears());
    }
}
