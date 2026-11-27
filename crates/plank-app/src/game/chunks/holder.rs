//! One loaded (or loading) chunk position and what may happen to it.

use std::sync::Arc;

use plank_game::entity::item::ItemEntity;
use plank_nbt::Compound;
use plank_ports::{ConnectionId, EntityLoadResult, SaveIntent};
use plank_world::{Chunk, ProtoCarry};

use super::super::light::HolderLight;
use super::generation::CancelFlag;

/// Where a chunk position is in its lifecycle.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum HolderState {
    /// Wanted, but no load was issued yet (waiting for a load slot, R73).
    Queued,
    /// One `load_chunk` is outstanding. The holder lives until its completion arrives, so a
    /// position never has two loads in flight (R73). `doomed` means it was unloaded while
    /// loading: the result is dropped and the holder removed when it arrives.
    Loading {
        /// Remove the holder when the completion arrives.
        doomed: bool,
    },
    /// Waiting for the generator (the stored chunk was missing, unfinished or unreadable,
    /// R78). `persistence` and `intent` are already fixed; a non-persistent generator turns
    /// `Persistent` into `Volatile(NotReproducible)` when it runs.
    Generating {
        /// Whether the generated chunk may be saved.
        persistence: Persistence,
        /// What its saves may overwrite.
        intent: SaveIntent,
        /// The stored proto chunk's carry, adopted by the generated chunk (R19).
        carry: Option<Box<ProtoCarry>>,
    },
    /// Handed to the generation workers ([`super::generation`]); the chunk arrives through
    /// the inbox. Unloading the holder cancels the request. The fields are those of
    /// `Generating`.
    GenerationPending {
        /// Whether the generated chunk may be saved.
        persistence: Persistence,
        /// What its saves may overwrite.
        intent: SaveIntent,
        /// The stored proto chunk's carry, adopted by the generated chunk (R19).
        carry: Option<Box<ProtoCarry>>,
        /// Cancels the request when the holder unloads first.
        cancel: CancelFlag,
    },
    /// Loaded and usable.
    Ready {
        /// The chunk.
        chunk: Box<Chunk>,
        /// Whether it may be saved.
        persistence: Persistence,
        /// What its saves may overwrite.
        intent: SaveIntent,
    },
}

/// Whether a chunk may ever be written back (D9, D10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Persistence {
    /// Saved on unload, autosave and shutdown when dirty.
    Persistent,
    /// Never saved this session.
    Volatile(VolatileReason),
}

/// Why a chunk is never saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VolatileReason {
    /// The stored chunk was saved by a version Plank does not read.
    Refused,
    /// The stored chunk is damaged or could not be read.
    Corrupt,
    /// The generator cannot reproduce the world's stored generator (an empty stand-in).
    NotReproducible,
    /// Storage refused a save (the slot is protected or was found unreadable).
    SaveRefused,
    /// A save failed permanently (too large or not encodable); retrying cannot help.
    SaveFailed,
}

/// The state of one chunk position plus its bookkeeping.
#[derive(Debug)]
pub(crate) struct ChunkHolder {
    /// How many players' loaded squares contain this position.
    pub refs: u32,
    /// The lifecycle state.
    pub state: HolderState,
    /// Tags this holder's current pending unload; a ticket bump changes it so older unload
    /// entries are ignored. Values come from a manager-wide counter, so a removed and
    /// re-created holder never matches an old entry.
    pub unload_epoch: u32,
    /// Tags this holder's current autosave entry, like `unload_epoch`.
    pub autosave_epoch: u32,
    /// The player whose in-flight load budget this holder's outstanding load uses.
    pub issued_by: Option<ConnectionId>,
    /// The chunk's entity slot (D27), known once the load completed.
    pub entities: Option<EntitySlot>,
    /// Whether the chunk is lit, and its light sections changed since the last broadcast
    /// (M8 D34, D35).
    pub light: HolderLight,
    /// The chunk's post-processing ran (vanilla runs it once, when the chunk and its 8
    /// neighbours are full, before the chunk is sent or ticks).
    pub post_processed: bool,
}

/// One chunk's entity slot (D27, ADR 0010): what was loaded and what was last handed to
/// storage. The simulated items themselves live in the manager's item store.
#[derive(Debug)]
pub(crate) struct EntitySlot {
    /// The slot may be written (`Missing` or `Loaded`); never after `Refused`, `Corrupt` or a
    /// refused save.
    pub writable: bool,
    /// The loaded root ([`plank_ports::StoredEntities::raw`]), handed back on every save.
    pub raw: Option<Arc<Compound>>,
    /// Entities Plank does not simulate, verbatim and in disk order.
    pub opaque: Vec<Compound>,
    /// Loaded items not yet in the item store (the chunk is not `Ready` yet).
    pub pending: Vec<ItemEntity>,
    /// The slot on disk (or in storage's queue) holds entities, so an empty list must be
    /// saved once to clear it.
    pub stored_any: bool,
    /// The last save (or the load) included simulated items, so the next save must rewrite
    /// them even if none are left.
    pub stored_items: bool,
}

impl EntitySlot {
    /// The slot of a completed load: items whose `Item` decodes are simulated, everything
    /// else stays opaque (D19, D27).
    pub fn from_load(result: EntityLoadResult) -> Self {
        let writable = result.is_writable();
        let (entities, raw) = match result {
            EntityLoadResult::Loaded(stored) => (stored.entities, Some(stored.raw)),
            _ => (Vec::new(), None),
        };
        let stored_any = !entities.is_empty();
        let mut opaque = Vec::new();
        let mut pending = Vec::new();
        for entity in entities {
            match ItemEntity::from_nbt(&entity) {
                Some(item) => pending.push(item),
                None => opaque.push(entity),
            }
        }
        Self {
            writable,
            raw,
            opaque,
            stored_items: !pending.is_empty(),
            pending,
            stored_any,
        }
    }
}

impl ChunkHolder {
    /// A newly wanted position.
    pub fn queued(unload_epoch: u32) -> Self {
        Self {
            refs: 0,
            state: HolderState::Queued,
            unload_epoch,
            autosave_epoch: 0,
            issued_by: None,
            entities: None,
            light: HolderLight::default(),
            post_processed: false,
        }
    }

    /// The chunk, when the holder is `Ready`.
    pub fn chunk(&self) -> Option<&Chunk> {
        match &self.state {
            HolderState::Ready { chunk, .. } => Some(chunk),
            _ => None,
        }
    }

    /// Whether the holder is `Ready`.
    pub fn is_ready(&self) -> bool {
        matches!(self.state, HolderState::Ready { .. })
    }
}
