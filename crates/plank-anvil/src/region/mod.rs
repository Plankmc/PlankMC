//! Region files (`r.<x>.<z>.mca`) and external chunk files (`c.<x>.<z>.mcc`) (R1-R5).
//!
//! Stub: the types and signatures are final; the implementation arrives with the region work
//! (M3). Until then a region file can never be opened, so no method of [`RegionFile`] can run.

use std::convert::Infallible;
use std::io;
use std::path::Path;

use plank_types::ChunkPos;

use crate::compression::RegionCompression;
use crate::error::RegionError;

/// Whether entries that overlap another entry, or extend past the end of the file, are
/// detected and protected (concern C6).
pub const DETECT_OVERLAPS: bool = true;

/// How a region file is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OpenMode {
    /// Read only: a missing file is `Ok(None)` and nothing is ever created or modified.
    ReadOnly,
    /// Read and write: a missing file is created.
    ReadWrite,
}

/// A stored chunk record, still compressed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawRecord {
    /// The stored compression id (without the external flag); possibly unknown.
    pub compression: u8,
    /// Whether the payload came from an external `.mcc` file.
    pub external: bool,
    /// The compressed payload.
    pub bytes: Vec<u8>,
}

/// The state of a chunk's slot in the header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SlotState {
    /// No record.
    Empty,
    /// A record that can be read and replaced.
    Present,
    /// A slot that is never written or freed (zero sector count, overlap, unreadable).
    Protected,
}

/// One open region file, owned by a single storage worker.
#[derive(Debug)]
pub struct RegionFile {
    never: Infallible,
}

impl RegionFile {
    /// Opens the region file at `path`. In [`OpenMode::ReadOnly`] a missing file is
    /// `Ok(None)`; any other error is `Err(RegionError::Io)`.
    pub fn open(path: &Path, mode: OpenMode) -> Result<Option<Self>, RegionError> {
        Err(RegionError::Io(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "{}: region files are not implemented yet ({mode:?})",
                path.display()
            ),
        )))
    }

    /// `open(path, OpenMode::ReadOnly)`: the file is never created or modified.
    pub fn open_read_only(path: &Path) -> Result<Option<Self>, RegionError> {
        Self::open(path, OpenMode::ReadOnly)
    }

    /// The record of `pos`, or `None` for an empty slot.
    pub fn read(&mut self, _pos: ChunkPos) -> Result<Option<RawRecord>, RegionError> {
        match self.never {}
    }

    /// The state of `pos`'s slot.
    pub fn slot_state(&self, _pos: ChunkPos) -> SlotState {
        match self.never {}
    }

    /// Protects `pos`'s slot in memory after its record was found unreadable.
    pub fn mark_corrupt(&mut self, _pos: ChunkPos) {
        match self.never {}
    }

    /// Writes a compressed record for `pos` with the timestamp `timestamp` (seconds). Refuses
    /// protected slots and read-only files.
    pub fn write(
        &mut self,
        _pos: ChunkPos,
        _compression: RegionCompression,
        _compressed: &[u8],
        _timestamp: u32,
    ) -> Result<(), RegionError> {
        match self.never {}
    }

    /// Empties `pos`'s slot.
    pub fn clear(&mut self, _pos: ChunkPos, _timestamp: u32) -> Result<(), RegionError> {
        match self.never {}
    }

    /// The positions whose slots hold a record.
    pub fn occupied(&self) -> Vec<ChunkPos> {
        match self.never {}
    }

    /// Whether this file was written since it was opened.
    pub fn written(&self) -> bool {
        match self.never {}
    }

    /// Syncs the file to disk if it was written.
    pub fn sync(&mut self) -> Result<(), RegionError> {
        match self.never {}
    }

    /// Closes the file: pads and syncs it if it was written (R5).
    pub fn close(self) -> Result<(), RegionError> {
        match self.never {}
    }
}
