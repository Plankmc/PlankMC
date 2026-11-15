//! Helpers shared by the integration tests of `plank-anvil`.
//!
//! * Fixture access: the committed golden fixtures live in `tests/fixtures/26.3/` at the
//!   workspace root. Tests never open a fixture in place; they copy it to a temporary folder
//!   first ([`copy_fixture`]), so a bug can never modify a committed file.
//! * Record decoding: golden chunks are stored as exact region records
//!   (`[length: u32 BE][compression id][payload]`). The decoder here is deliberately
//!   independent of the code under test (it uses neither `RegionFile` nor
//!   `RegionCompression`), so region and codec tests compare the adapter with a second
//!   implementation. It decodes ids 1 (gzip), 2 (zlib) and 3 (none); LZ4 (4) and anything
//!   else are reported as unsupported.
//!
//! Each test binary uses a subset of these helpers.
#![allow(dead_code)]

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use flate2::Compression;
use flate2::read::{MultiGzDecoder, ZlibDecoder};
use flate2::write::{GzEncoder, ZlibEncoder};
use plank_nbt::Compound;
use tempfile::TempDir;

/// The folder of the 26.3 golden fixtures.
pub fn fixtures_dir() -> PathBuf {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.extend(["..", "..", "tests", "fixtures", "26.3"]);
    path
}

/// The path of a fixture, relative to [`fixtures_dir`] (with `/` separators).
pub fn fixture(relative: &str) -> PathBuf {
    let mut path = fixtures_dir();
    path.extend(relative.split('/'));
    path
}

/// The bytes of a fixture file.
pub fn read_fixture(relative: &str) -> Result<Vec<u8>, String> {
    let path = fixture(relative);
    fs::read(&path).map_err(|e| format!("cannot read fixture {}: {e}", path.display()))
}

/// Copies a fixture file or folder into a new temporary folder and returns the folder (keep
/// it alive) and the path of the copy inside it.
pub fn copy_fixture(relative: &str) -> Result<(TempDir, PathBuf), String> {
    let source = fixture(relative);
    let temp = tempfile::tempdir().map_err(|e| format!("cannot create a temp dir: {e}"))?;
    let name = source
        .file_name()
        .ok_or_else(|| format!("fixture path {} has no name", source.display()))?;
    let target = temp.path().join(name);
    copy_recursively(&source, &target)?;
    Ok((temp, target))
}

/// Copies a file, or a folder and everything in it.
pub fn copy_recursively(source: &Path, target: &Path) -> Result<(), String> {
    let error = |e: std::io::Error| format!("cannot copy {}: {e}", source.display());
    if source.is_dir() {
        fs::create_dir_all(target).map_err(error)?;
        for entry in fs::read_dir(source).map_err(error)? {
            let entry = entry.map_err(error)?;
            copy_recursively(&entry.path(), &target.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        fs::copy(source, target).map(|_| ()).map_err(error)
    }
}

/// The parts of a region record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Record<'a> {
    /// The compression id without the external flag.
    pub compression: u8,
    /// Whether the external flag (`0x80`) is set: the payload lives in a `.mcc` file.
    pub external: bool,
    /// The payload (`length - 1` bytes; anything after it, such as sector padding, is ignored).
    pub payload: &'a [u8],
}

/// Splits a region record into its parts, checking its length field.
pub fn split_record(record: &[u8]) -> Result<Record<'_>, String> {
    let Some((header, rest)) = record.split_first_chunk::<5>() else {
        return Err(format!("a record needs 5 bytes, got {}", record.len()));
    };
    let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
    let length = usize::try_from(length).map_err(|e| e.to_string())?;
    if length == 0 {
        return Err("record length 0".to_owned());
    }
    let payload = rest
        .get(..length - 1)
        .ok_or_else(|| format!("record length {length} but only {} bytes", rest.len() + 1))?;
    Ok(Record {
        compression: header[4] & 0x7f,
        external: header[4] & 0x80 != 0,
        payload,
    })
}

/// Decompresses a payload stored with compression id 1, 2 or 3.
pub fn decompress(compression: u8, payload: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let read = match compression {
        1 => MultiGzDecoder::new(payload).read_to_end(&mut out),
        2 => ZlibDecoder::new(payload).read_to_end(&mut out),
        3 => {
            out.extend_from_slice(payload);
            Ok(out.len())
        }
        4 => return Err("LZ4 records (id 4) are not decoded by the test helpers".to_owned()),
        other => return Err(format!("unknown compression id {other}")),
    };
    read.map(|_| out)
        .map_err(|e| format!("id {compression} payload does not decompress: {e}"))
}

/// The uncompressed NBT bytes of an internal record with compression id 1, 2 or 3.
pub fn record_nbt_bytes(record: &[u8]) -> Result<Vec<u8>, String> {
    let parts = split_record(record)?;
    if parts.external {
        return Err("the payload of an external record is in its .mcc file".to_owned());
    }
    decompress(parts.compression, parts.payload)
}

/// The NBT root of an internal record with compression id 1, 2 or 3 (exactly one root, no
/// trailing bytes).
pub fn record_nbt(record: &[u8]) -> Result<Compound, String> {
    let bytes = record_nbt_bytes(record)?;
    plank_nbt::from_file_bytes(&bytes)
        .map(|(_, root)| root)
        .map_err(|e| format!("record payload is not one NBT document: {e}"))
}

/// Builds a record of `nbt` bytes with compression id 1, 2 or 3, as a region file stores it
/// (without sector padding).
pub fn make_record(compression: u8, nbt: &[u8]) -> Result<Vec<u8>, String> {
    let payload = match compression {
        1 => {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            encoder
                .write_all(nbt)
                .and_then(|()| encoder.finish())
                .map_err(|e| e.to_string())?
        }
        2 => {
            let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
            encoder
                .write_all(nbt)
                .and_then(|()| encoder.finish())
                .map_err(|e| e.to_string())?
        }
        3 => nbt.to_vec(),
        other => return Err(format!("cannot build records with compression id {other}")),
    };
    let length = u32::try_from(payload.len() + 1).map_err(|e| e.to_string())?;
    let mut record = Vec::with_capacity(payload.len() + 5);
    record.extend_from_slice(&length.to_be_bytes());
    record.push(compression);
    record.extend_from_slice(&payload);
    Ok(record)
}
