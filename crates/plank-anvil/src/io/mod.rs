//! The storage engine: chunk workers keyed by region and the meta worker, behind the
//! [`WorldStorage`] port (§3.4 of the M3 design).
//!
//! Stub: the type is final; the engine arrives with the storage engine work (M3). Until then
//! an [`AnvilStorage`] cannot be created, so none of its methods can run.

use std::convert::Infallible;

use plank_ports::{
    ChunkKey, ChunkSave, LevelSave, PlayerLoadRequest, PlayerSave, ShutdownReport, StorageBacklog,
    WorldStorage,
};
use uuid::Uuid;

/// Anvil world storage, started from an opened world.
#[derive(Debug)]
pub struct AnvilStorage {
    never: Infallible,
}

impl WorldStorage for AnvilStorage {
    fn load_chunk(&self, _key: ChunkKey) {
        match self.never {}
    }

    fn save_chunk(&self, _key: ChunkKey, _save: ChunkSave) {
        match self.never {}
    }

    fn load_player(&self, _request: PlayerLoadRequest) {
        match self.never {}
    }

    fn save_player(&self, _uuid: Uuid, _save: PlayerSave) {
        match self.never {}
    }

    fn save_level(&self, _save: LevelSave) {
        match self.never {}
    }

    fn flush(&self, _token: u64) {
        match self.never {}
    }

    fn backlog(&self) -> StorageBacklog {
        match self.never {}
    }

    fn shutdown(&self) -> ShutdownReport {
        match self.never {}
    }
}
