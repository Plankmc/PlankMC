//! Region files (`r.<x>.<z>.mca`) and external chunk files (`c.<x>.<z>.mcc`) (R1-R5).
//!
//! A region file stores the 32×32 chunks of one region in 4 KiB sectors behind an 8 KiB
//! header: 1024 big-endian location entries (`sector << 8 | count`) and 1024 timestamps.
//! Each record is `[length u32 BE][compression id][payload]`; a record that would need 256
//! sectors or more lives in `c.<x>.<z>.mcc` next to the region file, behind a 1-sector stub.
//!
//! [`RegionFile`] follows vanilla's `RegionFile` with three safety changes from the M3
//! design:
//!
//! * **Never overwrite what cannot be read.** Header entries with a zero sector count,
//!   entries that overlap another entry and entries that run past the end of the file are
//!   *protected*: their sectors stay reserved and the slot is never written or freed
//!   ([`SlotState::Protected`]). Vanilla drops such entries and later allocates over them.
//! * **I/O errors are not absence.** A region file that does not exist is `Ok(None)`; any other
//!   failure is an error, so the caller never treats an unreadable chunk as missing.
//! * **Crash-safe external chunks.** The synced `.mcc` payload is committed before the header,
//!   so a crash at any step leaves a valid old or new copy (vanilla renames it after the header).
//!   A chunk that stays external keeps the compression its stub already names — the payload
//!   and the marker cannot change codecs in one step without a stop between them pairing one
//!   with the other — so a changed `region-file-compression` applies to it only once it next
//!   passes through an internal slot.
//!
//! Reading never creates or modifies a file; a file that was only read is never padded or
//! synced, so worlds Plank only looked at stay byte-identical.

mod bitmap;
mod file;

use std::io;

use plank_types::ChunkPos;

use crate::compression::RegionCompression;

pub use file::{RegionFile, WriteStep};

/// Whether entries that overlap another entry, or extend past the end of the file, are
/// detected and protected (concern C6). When `false`, such entries are used as vanilla uses
/// them.
pub const DETECT_OVERLAPS: bool = true;

/// The size of a sector.
pub const SECTOR_BYTES: u64 = 4096;

/// The size of the header: the location table and the timestamp table (2 sectors).
pub const HEADER_BYTES: usize = 8192;

/// A record that needs this many sectors or more is stored in an external `.mcc` file.
pub const EXTERNAL_SECTORS: u64 = 256;

/// The largest compressed payload a write accepts: what the official server can store, which
/// collects a record (5 bytes and the payload) in one Java array. Larger chunks fail with
/// [`crate::RegionError::TooLarge`]. Paper stops at 500 MiB and deletes the chunk.
pub const MAX_COMPRESSED_BYTES: usize = i32::MAX as usize - 8 - 5;

/// The largest decompressed structure file a reader accepts: 1 GiB, like the NBT heap quota.
/// The records of the world have no limit ([`WORLD_RECORD_BYTES`]).
pub const MAX_DECOMPRESSED_BYTES: usize = 1 << 30;

/// The decompressed bytes accepted from a record of the world folder: no limit, like the
/// official server, so that everything that was stored is read back.
pub const WORLD_RECORD_BYTES: usize = usize::MAX;

/// How a region file is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OpenMode {
    /// Read only: a missing file is `Ok(None)` and nothing is ever created or modified.
    ReadOnly,
    /// Read and write: a missing file (and its folder) is created.
    ReadWrite,
}

/// A stored chunk record, still compressed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawRecord {
    /// The stored compression id (without the external flag). [`RegionFile::read`] only
    /// returns records whose id is known ([`RegionCompression::from_id`]); unknown ids,
    /// including vanilla's custom id 127, are reported as corrupt.
    pub compression: u8,
    /// Whether the payload came from an external `.mcc` file.
    pub external: bool,
    /// The compressed payload.
    pub bytes: Vec<u8>,
}

impl RawRecord {
    /// The record's compression, or `None` for an unknown id.
    pub fn compression(&self) -> Option<RegionCompression> {
        RegionCompression::from_id(self.compression)
    }

    /// Decompresses the payload until its end, an error or `limit` bytes (normally
    /// [`WORLD_RECORD_BYTES`]), returning the bytes produced and the error that stopped
    /// it, if any (see [`RegionCompression::decompress_prefix`]). An unknown compression id
    /// produces nothing and an error.
    pub fn decompress_prefix(&self, limit: usize) -> (Vec<u8>, Option<io::Error>) {
        match self.compression() {
            Some(compression) => compression.decompress_prefix(&self.bytes, limit),
            None => (
                Vec::new(),
                Some(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unknown compression id {}", self.compression),
                )),
            ),
        }
    }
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

/// The region coordinates of a chunk (`chunk >> 5`, an arithmetic shift).
pub const fn region_of(chunk: ChunkPos) -> (i32, i32) {
    (chunk.x >> 5, chunk.z >> 5)
}

/// The name of the region file holding a chunk: `r.<x>.<z>.mca` (R1).
pub fn region_file_name(chunk: ChunkPos) -> String {
    let (x, z) = region_of(chunk);
    format!("r.{x}.{z}.mca")
}

/// The name of a chunk's external file: `c.<x>.<z>.mcc`, with chunk coordinates (R1).
pub fn external_file_name(chunk: ChunkPos) -> String {
    format!("c.{}.{}.mcc", chunk.x, chunk.z)
}

/// The index of a chunk's slot in its region's header: `(x & 31) + (z & 31) * 32`.
pub const fn slot_index(chunk: ChunkPos) -> usize {
    // Both operands are in 0..32 after the mask, so the casts are exact.
    #[allow(clippy::cast_sign_loss)]
    let index = (chunk.x & 31) as usize + (chunk.z & 31) as usize * 32;
    index
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_slots_follow_vanilla() {
        let chunk = ChunkPos::new(-1, 33);
        assert_eq!(region_of(chunk), (-1, 1));
        assert_eq!(region_file_name(chunk), "r.-1.1.mca");
        assert_eq!(external_file_name(chunk), "c.-1.33.mcc");
        assert_eq!(slot_index(chunk), 31 + 32);
        assert_eq!(slot_index(ChunkPos::new(0, 0)), 0);
        assert_eq!(slot_index(ChunkPos::new(-32, -1)), 31 * 32);
        assert_eq!(region_file_name(ChunkPos::new(-33, 0)), "r.-2.0.mca");
    }

    #[test]
    fn unknown_ids_do_not_decompress() {
        let record = RawRecord {
            compression: 127,
            external: false,
            bytes: vec![1, 2, 3],
        };
        assert_eq!(record.compression(), None);
        let (bytes, error) = record.decompress_prefix(WORLD_RECORD_BYTES);
        assert!(bytes.is_empty());
        assert!(error.is_some());

        let record = RawRecord {
            compression: 3,
            external: false,
            bytes: vec![1, 2, 3],
        };
        assert_eq!(record.compression(), Some(RegionCompression::None));
        assert_eq!(record.decompress_prefix(2).0, [1, 2]);
    }
}
