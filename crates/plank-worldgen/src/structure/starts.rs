//! Structure starts: the set walk for a chunk (`ChunkGenerator.createStructures`), the
//! weighted selection inside a set, references for the chunks around a start, and the
//! thread-safe start cache.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use plank_types::ChunkPos;

use super::types::StructureStart;

/// A start shared between the chunks that reference it. Pieces may change while they are
/// post-processed, so the start is behind a lock.
pub type SharedStart = Arc<Mutex<StructureStart>>;

/// The starts computed so far, by start chunk and structure registry index.
#[derive(Debug, Default)]
pub struct StartCache {
    starts: Mutex<HashMap<(ChunkPos, usize), SharedStart>>,
}

impl StartCache {
    /// An empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// The start of structure `structure` at `chunk`, if computed.
    pub fn get(&self, chunk: ChunkPos, structure: usize) -> Option<SharedStart> {
        self.starts
            .lock()
            .ok()
            .and_then(|starts| starts.get(&(chunk, structure)).cloned())
    }

    /// Stores `start` unless another thread stored one first; returns the stored start.
    pub fn insert(&self, chunk: ChunkPos, structure: usize, start: StructureStart) -> SharedStart {
        let start = Arc::new(Mutex::new(start));
        match self.starts.lock() {
            Ok(mut starts) => Arc::clone(starts.entry((chunk, structure)).or_insert(start)),
            Err(_) => start,
        }
    }

    /// The number of cached starts.
    pub fn len(&self) -> usize {
        self.starts.lock().map_or(0, |starts| starts.len())
    }

    /// Whether the cache is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
