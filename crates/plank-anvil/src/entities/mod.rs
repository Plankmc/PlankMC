//! Entity chunks: `entities/r.<x>.<z>.mca` records (ADR 0010, M7 design D27).
//!
//! A record is `{DataVersion, Position: [I; x, z], Entities: [...]}` (vanilla
//! `EntityStorage`), plus whatever else Paper or a plugin stored next to them. Plank keeps
//! entities as raw compounds ([`StoredEntities`]): the application decides which ones it
//! simulates and hands every other one back untouched, so this module only reads and writes
//! the record around the list:
//!
//! * [`decode`] gates the `DataVersion` (the chunk floor, ADR 0009), logs a record stored
//!   under another position (vanilla loads it anyway) and moves the `Entities` elements out
//!   of the root, leaving an empty list in their place so the key keeps its position;
//! * [`encode`] writes `DataVersion`, `Entities` and `Position` into the loaded root (vanilla's
//!   order for a new record), so a list saved unchanged produces the stored bytes again;
//! * [`loaded_from_save`] is what a load finds in a pending save (read-your-writes).
//!
//! The storage worker does the region I/O; an empty save clears the slot there.

use std::path::Path;
use std::sync::Arc;

use plank_nbt::{Compound, Tag};
use plank_ports::{EntityLoadResult, EntitySave, StoredEntities};
use plank_types::ChunkPos;
use tracing::error;

use crate::gate::{self, DataKind, Gate};

/// The root key of the entity list.
pub const ENTITIES: &str = "Entities";

/// The root key of the chunk position (an int array `[x, z]`).
pub const POSITION: &str = "Position";

/// The folder of a level's entity regions, next to `region`.
pub const FOLDER: &str = "entities";

/// Decodes a stored entity record found in the slot of `slot`. Never panics.
///
/// * `Refused` when the `DataVersion` is outside the supported range (it is never written);
/// * otherwise `Loaded`: the compound elements of `Entities` in disk order (other elements are
///   skipped, as vanilla's loader skips them) and the root with `Entities` emptied in place.
///
/// A record whose `Position` names another chunk is logged with vanilla's message and loaded
/// as this chunk's, like vanilla; the next save writes the right position.
pub fn decode(mut root: Compound, slot: ChunkPos, source: &Path) -> EntityLoadResult {
    if let Gate::Refuse { found } = gate::gate(DataKind::Chunk, gate::data_version(&root)) {
        return EntityLoadResult::Refused {
            data_version: found,
        };
    }
    let stored = root
        .get(POSITION)
        .and_then(position)
        .unwrap_or(ChunkPos::new(0, 0));
    if stored != slot {
        error!(
            file = %source.display(),
            "Chunk file at {slot} is in the wrong location. (Expected {slot}, got {stored})"
        );
    }
    let entities = match root.get_mut(ENTITIES) {
        Some(Tag::List(items)) => std::mem::take(items)
            .into_iter()
            .filter_map(|item| match item {
                Tag::Compound(entity) => Some(entity),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    EntityLoadResult::Loaded(Box::new(StoredEntities {
        entities,
        raw: Arc::new(root),
    }))
}

/// The record of a non-empty entity save of `pos`: the loaded root (or a new one) with
/// `DataVersion`, `Entities` and `Position` written; every other key is kept in place.
pub fn encode(save: &EntitySave, pos: ChunkPos) -> Compound {
    let mut root = save.raw.as_deref().cloned().unwrap_or_default();
    root.insert("DataVersion", gate::current_data_version());
    root.insert(
        ENTITIES,
        Tag::List(save.entities.iter().cloned().map(Tag::Compound).collect()),
    );
    root.insert(POSITION, Tag::IntArray(vec![pos.x, pos.z]));
    root
}

/// What a load of a slot finds while `save` is pending (or failed and kept): an empty save
/// is a cleared slot.
pub fn loaded_from_save(save: &EntitySave) -> EntityLoadResult {
    if save.clears() {
        return EntityLoadResult::Missing;
    }
    let raw = save.raw.clone().unwrap_or_else(|| {
        Arc::new(
            Compound::new()
                .with("DataVersion", gate::current_data_version())
                .with(ENTITIES, Tag::List(Vec::new())),
        )
    });
    EntityLoadResult::Loaded(Box::new(StoredEntities {
        entities: save.entities.clone(),
        raw,
    }))
}

/// A chunk position as vanilla's `readChunkPos` reads it: an int array of two elements (any
/// numeric collection of two elements is accepted).
#[allow(clippy::cast_possible_truncation)] // Java's `(int) long`
fn position(tag: &Tag) -> Option<ChunkPos> {
    let values: Vec<i32> = match tag {
        Tag::IntArray(values) => values.clone(),
        Tag::List(items) => items.iter().map(Tag::to_int).collect::<Option<_>>()?,
        Tag::LongArray(values) => values.iter().map(|&v| v as i32).collect(),
        _ => return None,
    };
    match values[..] {
        [x, z] => Some(ChunkPos::new(x, z)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(n: i32) -> Compound {
        Compound::new().with("id", "minecraft:item").with("Age", n)
    }

    fn record(entities: Vec<Tag>) -> Compound {
        Compound::new()
            .with("Paper.Marker", 1i8)
            .with(ENTITIES, Tag::List(entities))
            .with(POSITION, Tag::IntArray(vec![2, -3]))
            .with("DataVersion", gate::current_data_version())
    }

    fn loaded(result: EntityLoadResult) -> StoredEntities {
        match result {
            EntityLoadResult::Loaded(stored) => *stored,
            other => panic!("expected Loaded, got {other:?}"),
        }
    }

    #[test]
    fn decode_moves_the_list_out_and_encode_puts_it_back_in_place() {
        let root = record(vec![
            Tag::Compound(item(1)),
            Tag::Int(4),
            Tag::Compound(item(2)),
        ]);
        let stored = loaded(decode(root.clone(), ChunkPos::new(2, -3), Path::new("t")));
        assert_eq!(stored.entities, [item(1), item(2)]);
        assert_eq!(stored.raw.get(ENTITIES), Some(&Tag::List(Vec::new())));
        let keys: Vec<&str> = stored.raw.iter().map(|(k, _)| k).collect();
        assert_eq!(keys, ["Paper.Marker", ENTITIES, POSITION, "DataVersion"]);

        let save = EntitySave {
            entities: stored.entities.clone(),
            raw: Some(Arc::clone(&stored.raw)),
        };
        let again = encode(&save, ChunkPos::new(2, -3));
        // The skipped non-compound element is the only difference.
        let expected = record(vec![Tag::Compound(item(1)), Tag::Compound(item(2))]);
        assert_eq!(again, expected);
        let keys: Vec<&str> = again.iter().map(|(k, _)| k).collect();
        assert_eq!(keys, ["Paper.Marker", ENTITIES, POSITION, "DataVersion"]);
    }

    #[test]
    fn a_new_record_uses_vanillas_key_order() {
        let save = EntitySave {
            entities: vec![item(5)],
            raw: None,
        };
        let root = encode(&save, ChunkPos::new(-1, 7));
        let keys: Vec<&str> = root.iter().map(|(k, _)| k).collect();
        assert_eq!(keys, ["DataVersion", ENTITIES, POSITION]);
        assert_eq!(root.get(POSITION), Some(&Tag::IntArray(vec![-1, 7])));
    }

    #[test]
    fn other_versions_are_refused_and_misplaced_records_loaded() {
        let old = record(Vec::new()).with("DataVersion", 4000i32);
        assert_eq!(
            decode(old, ChunkPos::new(2, -3), Path::new("t")),
            EntityLoadResult::Refused {
                data_version: Some(4000)
            }
        );
        let none = Compound::new().with(ENTITIES, Tag::List(Vec::new()));
        assert_eq!(
            decode(none, ChunkPos::new(0, 0), Path::new("t")),
            EntityLoadResult::Refused { data_version: None }
        );
        let misplaced = record(vec![Tag::Compound(item(3))]);
        let stored = loaded(decode(misplaced, ChunkPos::new(9, 9), Path::new("t")));
        assert_eq!(stored.entities, [item(3)]);
        let no_list = Compound::new().with("DataVersion", gate::current_data_version());
        let stored = loaded(decode(no_list, ChunkPos::new(0, 0), Path::new("t")));
        assert!(stored.entities.is_empty());
        assert!(
            stored.raw.get(ENTITIES).is_none(),
            "nothing is added on load"
        );
    }

    #[test]
    fn pending_saves_read_back_as_saved() {
        assert_eq!(
            loaded_from_save(&EntitySave::clear()),
            EntityLoadResult::Missing
        );
        let stored = loaded(decode(
            record(vec![Tag::Compound(item(1))]),
            ChunkPos::new(2, -3),
            Path::new("t"),
        ));
        let save = EntitySave {
            entities: vec![item(1), item(9)],
            raw: Some(Arc::clone(&stored.raw)),
        };
        let back = loaded(loaded_from_save(&save));
        assert_eq!(back.entities, [item(1), item(9)]);
        assert_eq!(back.raw, stored.raw, "the root reads back as loaded");
        let fresh = loaded(loaded_from_save(&EntitySave {
            entities: vec![item(2)],
            raw: None,
        }));
        let keys: Vec<&str> = fresh.raw.iter().map(|(k, _)| k).collect();
        assert_eq!(keys, ["DataVersion", ENTITIES]);
    }
}
