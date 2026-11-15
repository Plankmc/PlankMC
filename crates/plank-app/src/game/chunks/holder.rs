//! One loaded (or loading) chunk position and what may happen to it.

use plank_ports::{ConnectionId, SaveIntent};
use plank_world::{Chunk, ProtoCarry};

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
