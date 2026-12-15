//! Blocking helpers that read (and, for tests, rewrite) stored chunks outside the storage
//! engine.
//!
//! They are meant for tests and tools, never for a running server: they open region files
//! directly, so they must not be used on a world a running engine owns. Readers open region
//! files read-only, so inspected worlds are never modified (not even padded). Every helper
//! takes the folder holding the `r.<x>.<z>.mca` files (for example
//! [`crate::WorldPaths::region_dir`]).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use plank_data::dimension::DimensionType;
use plank_nbt::Compound;
use plank_ports::ChunkLoadResult;
use plank_types::ChunkPos;

use crate::codec::{self, CodecContext};
use crate::compression::{RegionCompression, RegionCompressor};
use crate::error::RegionError;
use crate::io::{load_from_region, now_secs};
use crate::region::{
    MAX_DECOMPRESSED_BYTES, OpenMode, RawRecord, RegionFile, SlotState, region_file_name,
};

/// What [`rewrite_full_chunks`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RewriteReport {
    /// FULL chunks decoded and written back.
    pub rewritten: usize,
    /// Occupied slots left alone: protos, refused, unreadable or protected records.
    pub skipped: usize,
}

/// The stored record of `pos`, still compressed: `Ok(None)` when its region file does not
/// exist or the slot is empty.
pub fn read_raw_record(region_dir: &Path, pos: ChunkPos) -> Result<Option<RawRecord>, RegionError> {
    match RegionFile::open_read_only(&region_dir.join(region_file_name(pos)))? {
        Some(mut region) => region.read(pos),
        None => Ok(None),
    }
}

/// The uncompressed NBT bytes of `pos`'s record (the whole decompressed stream).
///
/// A record whose decompression fails is reported as [`RegionError::Corrupt`], even when a
/// complete NBT root came before the damage (the engine would still load such a chunk).
pub fn read_chunk_bytes(region_dir: &Path, pos: ChunkPos) -> Result<Option<Vec<u8>>, RegionError> {
    let Some(record) = read_raw_record(region_dir, pos)? else {
        return Ok(None);
    };
    match record.decompress_prefix(MAX_DECOMPRESSED_BYTES) {
        (bytes, None) => Ok(Some(bytes)),
        (_, Some(e)) => Err(RegionError::Corrupt {
            x: pos.x,
            z: pos.z,
            reason: format!("decompression failed: {e}"),
        }),
    }
}

/// The NBT root compound of `pos`'s record, parsed like the engine parses it (trailing damage
/// after a complete root is ignored).
pub fn read_chunk_nbt(region_dir: &Path, pos: ChunkPos) -> Result<Option<Compound>, RegionError> {
    let Some(record) = read_raw_record(region_dir, pos)? else {
        return Ok(None);
    };
    parse_record(&record, pos).map(Some)
}

/// Loads `pos` exactly as a chunk worker would (decompression, the protected-slot check and
/// [`codec::decode_chunk`]), without the engine's pending saves.
pub fn load_chunk(
    region_dir: &Path,
    pos: ChunkPos,
    dimension: &'static DimensionType,
) -> Result<ChunkLoadResult, RegionError> {
    let path = region_dir.join(region_file_name(pos));
    let Some(mut region) = RegionFile::open_read_only(&path)? else {
        return Ok(ChunkLoadResult::Missing);
    };
    let ctx = CodecContext {
        dimension,
        source: &path,
    };
    Ok(load_from_region(&mut region, pos, &ctx).0)
}

/// Every occupied slot of every `r.<x>.<z>.mca` file in `region_dir`, sorted by position. A
/// folder that does not exist has none.
pub fn chunk_slots(region_dir: &Path) -> Result<Vec<(ChunkPos, SlotState)>, RegionError> {
    let mut slots = Vec::new();
    for path in region_files(region_dir)? {
        if let Some(region) = RegionFile::open_read_only(&path)? {
            slots.extend(
                region
                    .occupied()
                    .into_iter()
                    .map(|pos| (pos, region.slot_state(pos))),
            );
        }
    }
    slots.sort_by_key(|(pos, _)| (pos.x, pos.z));
    Ok(slots)
}

/// Writes `root` as the record of `pos` (creating the region file if needed), then closes the
/// region (padding it). For tests that plant specific stored chunks.
pub fn write_raw_chunk_nbt(
    region_dir: &Path,
    pos: ChunkPos,
    compression: RegionCompression,
    root: &Compound,
) -> Result<(), RegionError> {
    let raw = plank_nbt::to_file_bytes("", root).map_err(|e| corrupt_input(pos, &e))?;
    let compressed = RegionCompressor::new().compress(compression, &raw)?;
    let path = region_dir.join(region_file_name(pos));
    let mut region = RegionFile::open(&path, OpenMode::ReadWrite)?
        .ok_or_else(|| io::Error::other(format!("{} could not be created", path.display())))?;
    region.write(pos, compression, &compressed, now_secs())?;
    region.close()
}

/// Decodes every FULL chunk in `region_dir` and writes it back encoded by Plank (A2):
/// `LastUpdate` is kept, and each record keeps its compression unless `compression` is given.
/// Protos, refused, unreadable and protected records are skipped and left untouched.
///
/// This is what Plank would write for every chunk it loaded and saved, so a world rewritten
/// this way shows whether trusted light, the palette rule and carried keys survive in Paper.
pub fn rewrite_full_chunks(
    region_dir: &Path,
    dimension: &'static DimensionType,
    compression: Option<RegionCompression>,
) -> Result<RewriteReport, RegionError> {
    let mut report = RewriteReport::default();
    let mut compressor = RegionCompressor::new();
    for path in region_files(region_dir)? {
        let Some(mut region) = RegionFile::open(&path, OpenMode::ReadWrite)? else {
            continue;
        };
        let ctx = CodecContext {
            dimension,
            source: &path,
        };
        for pos in region.occupied() {
            if region.slot_state(pos) != SlotState::Present {
                report.skipped += 1;
                continue;
            }
            let Ok(Some(record)) = region.read(pos) else {
                report.skipped += 1;
                continue;
            };
            let Ok(root) = parse_record(&record, pos) else {
                report.skipped += 1;
                continue;
            };
            let last_update = root.long("LastUpdate").unwrap_or(0);
            let ChunkLoadResult::Loaded(chunk) = codec::decode_chunk(root, pos, &ctx) else {
                report.skipped += 1;
                continue;
            };
            let target = compression
                .or_else(|| record.compression())
                .unwrap_or_default();
            let encoded = codec::encode_chunk(&chunk, last_update, &ctx)
                .map_err(|e| corrupt_input(pos, &e))?;
            let raw = plank_nbt::to_file_bytes("", &encoded).map_err(|e| corrupt_input(pos, &e))?;
            region.write(pos, target, &compressor.compress(target, &raw)?, now_secs())?;
            report.rewritten += 1;
        }
        region.close()?;
    }
    Ok(report)
}

/// Decompresses a record and parses its NBT root, ignoring damage after a complete root (R3).
fn parse_record(record: &RawRecord, pos: ChunkPos) -> Result<Compound, RegionError> {
    let (bytes, error) = record.decompress_prefix(MAX_DECOMPRESSED_BYTES);
    match plank_nbt::from_file_prefix(&bytes) {
        Ok((_, root, _)) => Ok(root),
        Err(parse) => Err(RegionError::Corrupt {
            x: pos.x,
            z: pos.z,
            reason: match error {
                Some(e) => format!("invalid NBT ({parse}) after a decompression error: {e}"),
                None => format!("invalid NBT: {parse}"),
            },
        }),
    }
}

/// The region files (`r.<x>.<z>.mca`) in a folder, sorted by name.
fn region_files(region_dir: &Path) -> Result<Vec<PathBuf>, RegionError> {
    let entries = match fs::read_dir(region_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry?.path();
        // Vanilla only ever names region files `r.<x>.<z>.mca`, in lower case.
        let is_region = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("r."))
            && path.extension().is_some_and(|e| e == "mca");
        if is_region && path.is_file() {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn corrupt_input(pos: ChunkPos, error: &dyn std::fmt::Display) -> RegionError {
    RegionError::Corrupt {
        x: pos.x,
        z: pos.z,
        reason: format!("cannot encode: {error}"),
    }
}
