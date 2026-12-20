//! [`RegionFile`]: one open region file, owned by a single storage worker (G4).

use std::collections::hash_map::RandomState;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use plank_types::ChunkPos;
use tracing::warn;

use super::bitmap::SectorMap;
use super::{
    DETECT_OVERLAPS, EXTERNAL_SECTORS, HEADER_BYTES, MAX_COMPRESSED_BYTES, MAX_DECOMPRESSED_BYTES,
    OpenMode, RawRecord, SECTOR_BYTES, SlotState, external_file_name, slot_index,
};
use crate::compression::RegionCompression;
use crate::error::RegionError;

/// The number of slots (chunks) in a region.
const SLOTS: usize = 1024;

/// The largest sector number a header entry can hold (24 bits).
const MAX_SECTOR: u64 = 0x00FF_FFFF;

/// The stored sector count that Spigot used for chunks of 255 sectors or more; Paper then
/// recomputes the count from the record's length (PS `RegionFile.java.patch:7-14`).
const SATURATED_COUNT: u64 = 255;

/// The external flag of the compression byte.
const EXTERNAL_FLAG: u8 = 0x80;

/// How often a rename is attempted before a write gives up (as vanilla `Util.runWithRetries`).
const RENAME_ATTEMPTS: u32 = 10;

/// The pause between rename attempts, so a transient Windows sharing violation can clear.
const RENAME_RETRY_DELAY: Duration = Duration::from_millis(10);

/// Why a slot is protected (never written or freed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Protection {
    /// The header entry has a sector count of 0; the slot reads as corrupt.
    ZeroCount,
    /// The entry overlaps another entry; it stays readable.
    Overlap,
    /// The entry claims sectors past the end of the file; it stays readable.
    PastEnd,
    /// The record was found unreadable ([`RegionFile::mark_corrupt`]).
    Unreadable,
}

/// What the header says about a non-empty slot.
#[derive(Debug, Clone, Copy, Default)]
struct Slot {
    /// The first sector of the record.
    start: u64,
    /// The sectors of the record (recomputed for a saturated count of 255).
    count: u64,
    /// Why the slot is protected, if it is.
    protection: Option<Protection>,
}

/// A point inside [`RegionFile::write`] after which a test can simulate a crash
/// ([`RegionFile::crash_during_write`]). Tests only.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WriteStep {
    /// The new sectors hold the record (or the external stub, with the payload in a
    /// temporary file).
    RecordWritten,
    /// External records: the temporary file was renamed to `c.<x>.<z>.mcc` (internal records
    /// reach this step without doing anything).
    ExternalCommitted,
    /// The header on disk points at the new record.
    HeaderWritten,
}

/// One open region file, owned by a single storage worker.
///
/// The header is kept in memory: entries that cannot point at data (`sector < 2` or a start
/// beyond the end of the file) are cleared there, as vanilla does, and the next header
/// write persists the 0. Protected entries are persisted unchanged.
pub struct RegionFile {
    path: PathBuf,
    /// The folder of the region file, where `.mcc` and temporary files live.
    dir: PathBuf,
    file: File,
    mode: OpenMode,
    /// The first chunk of the region, from the file name (`(0, 0)` if the name is not
    /// `r.<x>.<z>.mca`).
    origin: ChunkPos,
    /// The location table as it is written back (cleared entries are 0).
    entries: Vec<u32>,
    timestamps: Vec<u32>,
    slots: Vec<Slot>,
    sectors: SectorMap,
    /// The length of the file.
    len: u64,
    /// Whether the file was modified since it was opened.
    written: bool,
}

impl fmt::Debug for RegionFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegionFile")
            .field("path", &self.path)
            .field("mode", &self.mode)
            .field("len", &self.len)
            .field("written", &self.written)
            .finish_non_exhaustive()
    }
}

impl RegionFile {
    /// Opens the region file at `path` (R2).
    ///
    /// * [`OpenMode::ReadOnly`]: a file that does not exist is `Ok(None)`, and nothing is ever
    ///   created or modified.
    /// * [`OpenMode::ReadWrite`]: a missing file is created, with its folder (region folders
    ///   are created on the first write, as in vanilla).
    ///
    /// Any other failure (permission, sharing violation, a directory at the path, an error
    /// reading the header) is `Err(RegionError::Io)`: the caller must treat the region as
    /// unreadable, never as absent.
    pub fn open(path: &Path, mode: OpenMode) -> Result<Option<Self>, RegionError> {
        let file = match mode {
            OpenMode::ReadOnly => match OpenOptions::new().read(true).open(path) {
                Ok(file) => file,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(RegionError::Io(e)),
            },
            OpenMode::ReadWrite => {
                fs::create_dir_all(parent_dir(path))?;
                OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(path)?
            }
        };
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(RegionError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a regular file", path.display()),
            )));
        }
        let mut region = Self {
            path: path.to_path_buf(),
            dir: parent_dir(path).to_path_buf(),
            file,
            mode,
            origin: region_origin(path),
            entries: vec![0; SLOTS],
            timestamps: vec![0; SLOTS],
            slots: vec![Slot::default(); SLOTS],
            sectors: SectorMap::new(),
            len: metadata.len(),
            written: false,
        };
        region.load_header()?;
        Ok(Some(region))
    }

    /// `open(path, OpenMode::ReadOnly)`: the file is never created or modified.
    pub fn open_read_only(path: &Path) -> Result<Option<Self>, RegionError> {
        Self::open(path, OpenMode::ReadOnly)
    }

    /// The path of the region file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The record of `pos`, or `None` for an empty slot (R3).
    ///
    /// `Err(RegionError::Corrupt)` for a record that cannot be read: a zero-count slot, fewer
    /// than 5 bytes, a length of 0 or longer than the sectors hold, an unknown compression id
    /// (vanilla's custom id 127 included), a missing external file. `Err(RegionError::Io)`
    /// for an I/O error. Neither ever means "missing": vanilla regenerates over such chunks,
    /// Plank keeps them (D9).
    ///
    /// The length field is authoritative, so stale bytes after a record are ignored, and the
    /// last record of an unpadded file may end short of its last sector.
    pub fn read(&mut self, pos: ChunkPos) -> Result<Option<RawRecord>, RegionError> {
        let index = slot_index(pos);
        if self.entries[index] == 0 {
            return Ok(None);
        }
        let slot = self.slots[index];
        if slot.protection == Some(Protection::ZeroCount) {
            return Err(corrupt(pos, "its header entry has a sector count of 0"));
        }
        let offset = slot.start * SECTOR_BYTES;
        let claimed = slot.count * SECTOR_BYTES;
        let available = claimed.min(self.len.saturating_sub(offset));
        let mut header = [0u8; 5];
        let read = read_at(&mut self.file, offset, &mut header)?;
        if read < header.len() || available < 5 {
            return Err(corrupt(
                pos,
                &format!(
                    "the record header is truncated: expected {claimed} bytes but read {}",
                    available.min(read as u64)
                ),
            ));
        }
        let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
        let id = header[4];
        if length == 0 {
            return Err(corrupt(
                pos,
                "the chunk is allocated, but its stream is missing",
            ));
        }
        let external = id & EXTERNAL_FLAG != 0;
        let compression = id & !EXTERNAL_FLAG;
        if external {
            if length != 1 {
                warn!("Chunk has both internal and external streams");
            }
            check_compression(pos, compression)?;
            let bytes = self.read_external(pos)?;
            return Ok(Some(RawRecord {
                compression,
                external: true,
                bytes,
            }));
        }
        let stream = u64::from(length) - 1;
        if stream > available - 5 {
            return Err(corrupt(
                pos,
                &format!(
                    "the stream is truncated: expected {stream} bytes but read {}",
                    available - 5
                ),
            ));
        }
        check_compression(pos, compression)?;
        // `stream` is bounded by the file length, which was read into memory before.
        let mut bytes = vec![0u8; usize::try_from(stream).unwrap_or(usize::MAX)];
        let read = read_at(&mut self.file, offset + 5, &mut bytes)?;
        if read < bytes.len() {
            return Err(corrupt(
                pos,
                &format!("the stream is truncated: expected {stream} bytes but read {read}"),
            ));
        }
        Ok(Some(RawRecord {
            compression,
            external: false,
            bytes,
        }))
    }

    /// The state of `pos`'s slot.
    pub fn slot_state(&self, pos: ChunkPos) -> SlotState {
        let index = slot_index(pos);
        if self.entries[index] == 0 {
            SlotState::Empty
        } else if self.slots[index].protection.is_some() {
            SlotState::Protected
        } else {
            SlotState::Present
        }
    }

    /// The timestamp (seconds since the epoch) stored for `pos`. Vanilla writes it on every
    /// write and clear but never reads it.
    pub fn timestamp(&self, pos: ChunkPos) -> u32 {
        self.timestamps[slot_index(pos)]
    }

    /// Protects `pos`'s slot in memory after its record was found unreadable: it is never
    /// written or freed while this file stays open (the header entry is kept). An empty slot
    /// has nothing to protect and is left alone.
    pub fn mark_corrupt(&mut self, pos: ChunkPos) {
        let index = slot_index(pos);
        if self.entries[index] == 0 {
            return;
        }
        let slot = &mut self.slots[index];
        if slot.protection.is_none() {
            slot.protection = Some(Protection::Unreadable);
            let (start, count) = (slot.start, slot.count);
            self.sectors.reserve(start, count);
        }
    }

    /// Writes a compressed record for `pos` with the timestamp `timestamp` (seconds) (R4).
    ///
    /// Refuses protected slots ([`RegionError::ProtectedSlot`]), payloads over
    /// [`MAX_COMPRESSED_BYTES`] ([`RegionError::TooLarge`], the old copy is kept) and files
    /// opened read-only. A record of 256 sectors or more goes to `c.<x>.<z>.mcc` behind the
    /// stub `00000001 | id|0x80`.
    ///
    /// The steps keep a valid copy on disk whenever the process stops: the new sectors are
    /// allocated (first fit) before the old ones are freed, the record is written, an external
    /// payload is synced and committed by renaming its temporary file, and only then is the
    /// header rewritten; a stale `.mcc` is deleted and the old sectors freed last. A rewrite
    /// that stays external keeps the compression the current stub names, so the payload and
    /// the marker stay paired at every step even when the configured compression changed.
    pub fn write(
        &mut self,
        pos: ChunkPos,
        compression: RegionCompression,
        compressed: &[u8],
        timestamp: u32,
    ) -> Result<(), RegionError> {
        self.write_steps(pos, compression, compressed, timestamp, None)
            .map(|_| ())
    }

    /// Runs [`Self::write`] up to and including `after`, then drops the file without padding
    /// or syncing, as a crash would. `Ok` once the step was reached. Tests only.
    #[doc(hidden)]
    pub fn crash_during_write(
        mut self,
        pos: ChunkPos,
        compression: RegionCompression,
        compressed: &[u8],
        timestamp: u32,
        after: WriteStep,
    ) -> Result<(), RegionError> {
        self.write_steps(pos, compression, compressed, timestamp, Some(after))
            .map(|_| ())
    }

    /// Empties `pos`'s slot, stamping `timestamp` (vanilla `clear`). Refuses protected slots
    /// and files opened read-only; an empty slot is left as it is.
    pub fn clear(&mut self, pos: ChunkPos, timestamp: u32) -> Result<(), RegionError> {
        self.ensure_writable()?;
        let index = slot_index(pos);
        let old_entry = self.entries[index];
        if old_entry == 0 {
            return Ok(());
        }
        let old = self.slots[index];
        if old.protection.is_some() {
            return Err(RegionError::ProtectedSlot { x: pos.x, z: pos.z });
        }
        let old_timestamp = self.timestamps[index];
        self.entries[index] = 0;
        self.timestamps[index] = timestamp;
        if let Err(e) = self.write_header() {
            // The header on disk may be either version: keep the old sectors taken.
            self.entries[index] = old_entry;
            self.timestamps[index] = old_timestamp;
            return Err(e.into());
        }
        self.remove_stale_external(pos);
        self.sectors.free(old.start, old.count);
        self.slots[index] = Slot::default();
        Ok(())
    }

    /// The positions whose slots hold a header entry (present or protected), in slot order.
    /// Positions are absolute when the file is named `r.<x>.<z>.mca`, and relative to the
    /// region otherwise.
    pub fn occupied(&self) -> Vec<ChunkPos> {
        (0..SLOTS)
            .filter(|&index| self.entries[index] != 0)
            .map(|index| self.position(index))
            .collect()
    }

    /// Whether this file was modified since it was opened (set by the first write or clear).
    pub fn written(&self) -> bool {
        self.written
    }

    /// Syncs the file to disk if it was written (R5 flush). A file only read is not touched.
    pub fn sync(&mut self) -> Result<(), RegionError> {
        if self.written {
            self.file.sync_all()?;
        }
        Ok(())
    }

    /// Closes the file (R5). Only if it was written: pads it to a whole sector by writing a
    /// zero byte at the last padded position, then syncs it. A file Plank only read is never
    /// modified, so a world stopped by Paper stays byte-identical.
    pub fn close(mut self) -> Result<(), RegionError> {
        if !self.written {
            return Ok(());
        }
        let len = self.file.metadata()?.len();
        let padded = len.next_multiple_of(SECTOR_BYTES);
        if padded != len {
            self.file.seek(SeekFrom::Start(padded - 1))?;
            self.file.write_all(&[0])?;
        }
        self.file.sync_all()?;
        Ok(())
    }

    /// Reads and validates the header (R2).
    fn load_header(&mut self) -> Result<(), RegionError> {
        let mut header = vec![0u8; HEADER_BYTES];
        let read = read_at(&mut self.file, 0, &mut header)?;
        if read != 0 && read != HEADER_BYTES {
            warn!(
                "Region file {} has truncated header: {read}",
                self.path.display()
            );
        }
        for index in 0..SLOTS {
            self.entries[index] = be_u32(&header, index * 4);
            self.timestamps[index] = be_u32(&header, HEADER_BYTES / 2 + index * 4);
        }
        self.classify_entries()
    }

    /// Sorts the header entries into cleared, protected and ordinary slots and takes their
    /// sectors.
    fn classify_entries(&mut self) -> Result<(), RegionError> {
        let path = self.path.display().to_string();
        let file_sectors = self.len.div_ceil(SECTOR_BYTES);
        // (start, end, slot) of every entry that may hold a record.
        let mut candidates: Vec<(u64, u64, usize)> = Vec::new();
        for index in 0..SLOTS {
            let entry = self.entries[index];
            if entry == 0 {
                continue;
            }
            let start = u64::from(entry >> 8);
            let count = u64::from(entry & 0xff);
            if start < 2 {
                warn!(
                    "Region file {path} has invalid sector at index: {index}; sector {start} \
                     overlaps with header"
                );
                self.entries[index] = 0;
                continue;
            }
            // A record cannot start beyond the end of the file: no byte of it exists, so
            // clearing the entry loses nothing (R2, V `RegionFile.java:92`). An entry that
            // starts exactly at the end is kept: it is protected below (past the end, or a
            // zero count) and reads as corrupt (R3: fewer than 5 bytes).
            if start * SECTOR_BYTES > self.len {
                warn!(
                    "Region file {path} has an invalid sector at index: {index}; sector {start} \
                     is out of bounds"
                );
                self.entries[index] = 0;
                continue;
            }
            if count == 0 {
                let reserved = self.zero_count_reservation(start)?;
                warn!(
                    "Region file {path}: entry {index} has a sector count of 0; its sectors are \
                     reserved and the slot will never be overwritten"
                );
                self.slots[index] = Slot {
                    start,
                    count: 0,
                    protection: Some(Protection::ZeroCount),
                };
                self.sectors.reserve(start, reserved);
                continue;
            }
            let count = if count == SATURATED_COUNT {
                self.recomputed_count(start)?
            } else {
                count
            };
            self.slots[index] = Slot {
                start,
                count,
                protection: None,
            };
            candidates.push((start, start + count, index));
        }

        if !DETECT_OVERLAPS {
            for &(start, end, _) in &candidates {
                self.sectors.mark_used(start, end - start);
            }
            return Ok(());
        }
        candidates.sort_unstable();
        let mut overlapping = vec![false; candidates.len()];
        for a in 0..candidates.len() {
            for b in a + 1..candidates.len() {
                if candidates[b].0 >= candidates[a].1 {
                    break;
                }
                overlapping[a] = true;
                overlapping[b] = true;
            }
        }
        for (k, &(start, end, index)) in candidates.iter().enumerate() {
            let protection = if overlapping[k] {
                warn!(
                    "Region file {path}: entry {index} overlaps another entry; the slot is \
                     protected and will never be overwritten"
                );
                Protection::Overlap
            } else if end > file_sectors {
                warn!(
                    "Region file {path}: entry {index} extends past the end of the file; the \
                     slot is protected and will never be overwritten"
                );
                Protection::PastEnd
            } else {
                self.sectors.mark_used(start, end - start);
                continue;
            };
            self.slots[index].protection = Some(protection);
            // The whole claimed range stays reserved, also past the end of the file, so a
            // growing file never allocates into it. A range that only a recomputed (255) count
            // claims is capped at 255 sectors past its start or the end of the file: those
            // bytes do not exist, and a garbage length must not make the file grow by
            // gigabytes.
            let capped = end.min((start + SATURATED_COUNT).max(file_sectors));
            self.sectors
                .reserve(start, capped.saturating_sub(start).max(1));
        }
        Ok(())
    }

    /// The sectors reserved for a zero-count entry at `start` (R2): the record's own length if
    /// it is plausible (`1 <= L` and the record fits in the file), otherwise 1 sector.
    fn zero_count_reservation(&mut self, start: u64) -> Result<u64, RegionError> {
        let offset = start * SECTOR_BYTES;
        let mut length = [0u8; 4];
        let read = read_at(&mut self.file, offset, &mut length)?;
        let length = u64::from(u32::from_be_bytes(length));
        if read == 4 && length >= 1 && offset + 4 + length <= self.len {
            Ok((length + 4).div_ceil(SECTOR_BYTES))
        } else {
            Ok(1)
        }
    }

    /// Paper's count for a saturated entry: `ceil((L + 4) / 4096)` from the record's length
    /// (missing bytes read as zero, as Java's partially filled buffer does).
    fn recomputed_count(&mut self, start: u64) -> Result<u64, RegionError> {
        let mut length = [0u8; 4];
        read_at(&mut self.file, start * SECTOR_BYTES, &mut length)?;
        Ok((u64::from(u32::from_be_bytes(length)) + 4).div_ceil(SECTOR_BYTES))
    }

    /// The compression named by the current record's stub, when that record is external
    /// with a known codec: the codec a rewrite in place must keep (see `write_steps`).
    fn old_external_compression(
        &mut self,
        old_entry: u32,
        old_start: u64,
    ) -> Result<Option<RegionCompression>, RegionError> {
        if old_entry == 0 {
            return Ok(None);
        }
        let mut marker = [0u8; 1];
        let read = read_at(&mut self.file, old_start * SECTOR_BYTES + 4, &mut marker)?;
        if read < marker.len() || marker[0] & EXTERNAL_FLAG == 0 {
            return Ok(None);
        }
        Ok(RegionCompression::from_id(marker[0] & !EXTERNAL_FLAG))
    }

    /// The payload to write for a chunk whose current record is external with a known
    /// codec different from the configured one: the payload re-encoded with the kept
    /// codec. Otherwise the configured payload stands (`None`).
    fn kept_external_payload(
        &mut self,
        pos: ChunkPos,
        compression: RegionCompression,
        compressed: &[u8],
        old_entry: u32,
        old_start: u64,
    ) -> Result<(RegionCompression, Option<Vec<u8>>), RegionError> {
        let Some(kept) = self.old_external_compression(old_entry, old_start)? else {
            return Ok((compression, None));
        };
        // Only a rewrite that stays external needs the kept codec. One that fits back
        // inside the region moves through the header like any internal write: the old
        // stub and payload stay paired until the header points at the internal record.
        let stays_external =
            (compressed.len() as u64 + 5).div_ceil(SECTOR_BYTES) >= EXTERNAL_SECTORS;
        if kept == compression || !stays_external {
            return Ok((compression, None));
        }
        let (raw, error) = compression.decompress_prefix(compressed, MAX_DECOMPRESSED_BYTES);
        if let Some(error) = error {
            return Err(RegionError::Io(io::Error::other(format!(
                "cannot re-encode chunk {pos} with its external compression {kept:?}: {error}"
            ))));
        }
        Ok((kept, Some(kept.compress(&raw)?)))
    }

    /// The write steps; `stop` ends after a step (a simulated crash), returning `Ok(true)`.
    fn write_steps(
        &mut self,
        pos: ChunkPos,
        compression: RegionCompression,
        compressed: &[u8],
        timestamp: u32,
        stop: Option<WriteStep>,
    ) -> Result<bool, RegionError> {
        self.ensure_writable()?;
        let index = slot_index(pos);
        let old_entry = self.entries[index];
        let old = self.slots[index];
        if old_entry != 0 && old.protection.is_some() {
            return Err(RegionError::ProtectedSlot { x: pos.x, z: pos.z });
        }
        // A chunk that stays external keeps the compression its current stub names. The
        // `.mcc` payload and the header stub cannot change codecs in one step: whichever
        // moved first, a stop between the two would pair the old marker with a payload it
        // cannot decode (vanilla's header-first order has the mirror-image window).
        // Keeping the old codec makes the commit-before-header order below safe at every
        // step; a changed configured compression applies when the chunk next passes
        // through an internal (or absent) slot, where the header ignores the `.mcc`
        // until it points at the new stub.
        let (compression, pinned_payload) =
            self.kept_external_payload(pos, compression, compressed, old_entry, old.start)?;
        let compressed = pinned_payload.as_deref().unwrap_or(compressed);
        if compressed.len() > MAX_COMPRESSED_BYTES {
            return Err(RegionError::TooLarge {
                x: pos.x,
                z: pos.z,
                bytes: compressed.len(),
            });
        }
        let needed = (compressed.len() as u64 + 5).div_ceil(SECTOR_BYTES);
        let external = needed >= EXTERNAL_SECTORS;
        let id = compression.id();
        let external_path = self.dir.join(external_file_name(pos));

        // The record bytes, or the stub and the payload in a temporary file.
        let (record, sectors, temp) = if external {
            warn!(
                "Saving oversized chunk {pos} ({} bytes) to external file {}",
                compressed.len() + 5,
                external_path.display()
            );
            let temp = write_temp(&self.dir, compressed)?;
            (vec![0, 0, 0, 1, id | EXTERNAL_FLAG], 1, Some(temp))
        } else {
            // The payload is at most 255 sectors, so its length fits in the field.
            let length = u32::try_from(compressed.len() + 1).unwrap_or(u32::MAX);
            let mut record = Vec::with_capacity(compressed.len() + 5);
            record.extend_from_slice(&length.to_be_bytes());
            record.push(id);
            record.extend_from_slice(compressed);
            (record, needed, None)
        };

        // 1. Allocate first fit, before anything is freed.
        let start = self.sectors.allocate(sectors);
        if start > MAX_SECTOR {
            self.sectors.free(start, sectors);
            remove_quietly(temp.as_deref());
            return Err(RegionError::Io(io::Error::other(format!(
                "{} is full: no sector below {MAX_SECTOR} is free",
                self.path.display()
            ))));
        }

        // 2. The record (or the stub).
        if let Err(e) = self.write_at(start * SECTOR_BYTES, &record) {
            self.sectors.free(start, sectors);
            remove_quietly(temp.as_deref());
            return Err(e.into());
        }
        if stop == Some(WriteStep::RecordWritten) {
            return Ok(true);
        }

        // 3. External only: commit the payload (synced in `write_temp`). While the header
        //    still says internal, the new `.mcc` is ignored; if the old record was external
        //    too, readers already see the new payload under the old stub — valid because
        //    the codec was kept (see the pinning above).
        if let Some(temp_path) = &temp
            && let Err(e) = rename_with_retries(temp_path, &external_path)
        {
            self.sectors.free(start, sectors);
            remove_quietly(temp.as_deref());
            return Err(e.into());
        }
        if stop == Some(WriteStep::ExternalCommitted) {
            return Ok(true);
        }

        // 4. Point the header at the new record.
        let old_timestamp = self.timestamps[index];
        // `start` is at most 24 bits and `sectors` at most 255.
        let entry = u32::try_from((start << 8) | sectors).unwrap_or(0);
        self.entries[index] = entry;
        self.timestamps[index] = timestamp;
        if let Err(e) = self.write_header() {
            // The header on disk may hold either entry: keep both copies' sectors taken.
            self.entries[index] = old_entry;
            self.timestamps[index] = old_timestamp;
            return Err(e.into());
        }
        if stop == Some(WriteStep::HeaderWritten) {
            return Ok(true);
        }

        // 5. Internal only: a `.mcc` left by an earlier external copy is stale now.
        if !external {
            self.remove_stale_external(pos);
        }

        // 6. Free the old copy.
        if old_entry != 0 {
            self.sectors.free(old.start, old.count);
        }
        self.slots[index] = Slot {
            start,
            count: sectors,
            protection: None,
        };
        Ok(false)
    }

    fn ensure_writable(&self) -> Result<(), RegionError> {
        match self.mode {
            OpenMode::ReadWrite => Ok(()),
            OpenMode::ReadOnly => Err(RegionError::Io(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} was opened read-only", self.path.display()),
            ))),
        }
    }

    /// Reads an external chunk file (R3): missing is corrupt, other I/O errors are errors.
    fn read_external(&self, pos: ChunkPos) -> Result<Vec<u8>, RegionError> {
        let path = self.dir.join(external_file_name(pos));
        let mut file = match File::open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(corrupt(
                    pos,
                    &format!("the external chunk file {} is missing", path.display()),
                ));
            }
            Err(e) => return Err(RegionError::Io(e)),
        };
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(corrupt(
                pos,
                &format!("the external chunk path {} is not a file", path.display()),
            ));
        }
        if metadata.len() > MAX_DECOMPRESSED_BYTES as u64 {
            return Err(corrupt(
                pos,
                &format!(
                    "the external chunk file {} has {} bytes, more than {MAX_DECOMPRESSED_BYTES}",
                    path.display(),
                    metadata.len()
                ),
            ));
        }
        let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0));
        file.read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    /// Deletes `pos`'s `.mcc` if it exists. A failure is only logged: the header no longer
    /// points at the file, so readers ignore it.
    fn remove_stale_external(&self, pos: ChunkPos) {
        let path = self.dir.join(external_file_name(pos));
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => warn!(
                "Cannot delete the stale external chunk file {}: {e}",
                path.display()
            ),
        }
    }

    /// Writes the whole 8 KiB header from memory.
    fn write_header(&mut self) -> io::Result<()> {
        let mut header = Vec::with_capacity(HEADER_BYTES);
        for entry in &self.entries {
            header.extend_from_slice(&entry.to_be_bytes());
        }
        for timestamp in &self.timestamps {
            header.extend_from_slice(&timestamp.to_be_bytes());
        }
        self.write_at(0, &header)
    }

    /// Writes `bytes` at `offset`, marking the file written (also when the write fails part
    /// way: the file may have changed, so it must be synced on close).
    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> io::Result<()> {
        self.written = true;
        self.file.seek(SeekFrom::Start(offset))?;
        self.file.write_all(bytes)?;
        self.len = self.len.max(offset + bytes.len() as u64);
        Ok(())
    }

    /// The position of a slot.
    fn position(&self, index: usize) -> ChunkPos {
        // `index` is below 1024, so both parts fit in an i32.
        let x = i32::try_from(index % 32).unwrap_or(0);
        let z = i32::try_from(index / 32).unwrap_or(0);
        ChunkPos::new(self.origin.x + x, self.origin.z + z)
    }
}

/// `RegionError::Corrupt` for `pos`.
fn corrupt(pos: ChunkPos, reason: &str) -> RegionError {
    RegionError::Corrupt {
        x: pos.x,
        z: pos.z,
        reason: reason.to_owned(),
    }
}

/// Accepts only compression ids Plank can decode (R3): an unknown id, or vanilla's custom
/// id 127 (which no server supports), makes the record corrupt.
fn check_compression(pos: ChunkPos, id: u8) -> Result<(), RegionError> {
    match (RegionCompression::from_id(id), id) {
        (Some(_), _) => Ok(()),
        (None, 127) => Err(corrupt(
            pos,
            "it uses a custom compression (id 127), which is not supported",
        )),
        (None, _) => Err(corrupt(
            pos,
            &format!("it has an invalid chunk stream version {id}"),
        )),
    }
}

/// Reads into `buf` from `offset` until it is full or the file ends; the bytes read.
fn read_at(file: &mut File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
    file.seek(SeekFrom::Start(offset))?;
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

/// The big-endian `u32` at `at` (the header buffer always holds it).
fn be_u32(bytes: &[u8], at: usize) -> u32 {
    bytes
        .get(at..at + 4)
        .and_then(|b| b.try_into().ok())
        .map_or(0, u32::from_be_bytes)
}

/// The folder a file lives in (`.` for a bare file name).
fn parent_dir(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

/// The first chunk of the region named by `r.<x>.<z>.mca`, or `(0, 0)`.
fn region_origin(path: &Path) -> ChunkPos {
    let parsed = path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("r."))
        .and_then(|name| name.strip_suffix(".mca"))
        .and_then(|name| name.split_once('.'))
        .and_then(|(x, z)| Some((x.parse::<i32>().ok()?, z.parse::<i32>().ok()?)))
        .and_then(|(x, z)| Some(ChunkPos::new(x.checked_mul(32)?, z.checked_mul(32)?)));
    parsed.unwrap_or_default()
}

/// Writes `bytes` to a new `tmp<random>.tmp` in `dir` (vanilla `Files.createTempFile(dir,
/// "tmp", null)`), removing it again if the write fails.
fn write_temp(dir: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    for _ in 0..64 {
        let path = dir.join(format!("tmp{}.tmp", random_token()));
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        // Synced before the rename that commits it, so the payload is durable before
        // the region header can point its stub at the file.
        let written = file.write_all(bytes).and_then(|()| file.sync_all());
        drop(file);
        return match written {
            Ok(()) => Ok(path),
            Err(e) => {
                let _ = fs::remove_file(&path);
                Err(e)
            }
        };
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("cannot create a unique temporary file in {}", dir.display()),
    ))
}

/// Removes a temporary file if there is one, ignoring errors (it is garbage either way).
fn remove_quietly(path: Option<&Path>) {
    if let Some(path) = path {
        let _ = fs::remove_file(path);
    }
}

/// Renames `from` to `to`, replacing `to`; retried, as a Windows sharing violation (an
/// antivirus or indexer holding the file) is often transient.
fn rename_with_retries(from: &Path, to: &Path) -> io::Result<()> {
    let mut attempt = 1;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if attempt >= RENAME_ATTEMPTS => return Err(e),
            Err(_) => {
                attempt += 1;
                thread::sleep(RENAME_RETRY_DELAY);
            }
        }
    }
}

/// A number that differs between calls, threads and processes (not cryptographic).
fn random_token() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    hasher.write_u32(std::process::id());
    if let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) {
        hasher.write_u128(now.as_nanos());
    }
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_origins_come_from_the_file_name() {
        assert_eq!(
            region_origin(Path::new("w/region/r.-1.2.mca")),
            ChunkPos::new(-32, 64)
        );
        assert_eq!(region_origin(Path::new("r.0.0.mca")), ChunkPos::new(0, 0));
        assert_eq!(
            region_origin(Path::new("entities.r.3.3.mca")),
            ChunkPos::default()
        );
        assert_eq!(region_origin(Path::new("r.x.0.mca")), ChunkPos::default());
        assert_eq!(region_origin(Path::new("r.0.0.mcc")), ChunkPos::default());
    }

    #[test]
    fn big_endian_reads_never_panic() {
        assert_eq!(be_u32(&[0, 0, 1, 2], 0), 0x0102);
        assert_eq!(be_u32(&[0, 0, 1], 0), 0);
        assert_eq!(be_u32(&[], 10), 0);
    }

    #[test]
    fn compression_ids_are_checked() {
        let pos = ChunkPos::new(1, 2);
        for id in 1..=4 {
            assert!(check_compression(pos, id).is_ok());
        }
        for id in [0, 5, 9, 126, 127] {
            match check_compression(pos, id) {
                Err(RegionError::Corrupt { x: 1, z: 2, reason }) => {
                    assert!(reason.contains(&id.to_string()), "{reason}");
                }
                other => panic!("id {id}: {other:?}"),
            }
        }
    }
}
