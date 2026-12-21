//! Region files, record compressions and `LZ4Block` against real Paper 26.3 data and
//! hand-built files (R1-R6, work package W1-A).
//!
//! Region files are built and inspected here byte by byte ([`Builder`], [`entries`]), without
//! the code under test, so the tests compare the adapter with a second reading of the format.
//! Fixtures are always copied to a temporary folder first.
#![allow(clippy::unwrap_used)] // test helpers fail loudly on setup errors

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use plank_anvil::region::{
    MAX_DECOMPRESSED_BYTES, OpenMode, RawRecord, RegionFile, SlotState, WriteStep,
};
use plank_anvil::{RegionCompression, RegionError, lz4block_compress, lz4block_decompress_prefix};
use plank_nbt::{Compound, Tag};
use plank_types::ChunkPos;
use proptest::prelude::*;
use tempfile::TempDir;

const SECTOR: usize = 4096;
const TIME: u32 = 1_794_690_813;

// --- test-side format helpers --------------------------------------------------------------

/// A region file built byte by byte.
struct Builder {
    bytes: Vec<u8>,
}

impl Builder {
    /// An empty header (8 KiB of zeros).
    fn new() -> Self {
        Self {
            bytes: vec![0; 2 * SECTOR],
        }
    }

    /// Sets the location entry of a slot.
    fn entry(mut self, slot: usize, sector: u32, count: u32) -> Self {
        let value = (sector << 8) | count;
        self.bytes[slot * 4..slot * 4 + 4].copy_from_slice(&value.to_be_bytes());
        self
    }

    /// Sets the timestamp of a slot.
    fn timestamp(mut self, slot: usize, time: u32) -> Self {
        let at = SECTOR + slot * 4;
        self.bytes[at..at + 4].copy_from_slice(&time.to_be_bytes());
        self
    }

    /// Puts `data` at the start of `sector`, growing the file to exactly its end.
    fn data(mut self, sector: usize, data: &[u8]) -> Self {
        let at = sector * SECTOR;
        if self.bytes.len() < at + data.len() {
            self.bytes.resize(at + data.len(), 0);
        }
        self.bytes[at..at + data.len()].copy_from_slice(data);
        self
    }

    /// Pads or cuts the file to `len` bytes.
    fn len(mut self, len: usize) -> Self {
        self.bytes.resize(len, 0);
        self
    }

    fn write(self, path: &Path) -> Vec<u8> {
        fs::write(path, &self.bytes).unwrap();
        self.bytes
    }
}

/// A record: `[length = payload + 1][id][payload]`.
fn record(id: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(payload.len() + 1)
        .unwrap()
        .to_be_bytes()
        .to_vec();
    out.push(id);
    out.extend_from_slice(payload);
    out
}

/// The non-zero location entries of a region file: slot -> (sector, count).
fn entries(bytes: &[u8]) -> BTreeMap<usize, (usize, usize)> {
    (0..1024)
        .filter_map(|slot| {
            let raw = bytes.get(slot * 4..slot * 4 + 4)?;
            let value = u32::from_be_bytes(raw.try_into().unwrap());
            (value != 0).then_some((slot, ((value >> 8) as usize, (value & 0xff) as usize)))
        })
        .collect()
}

/// The timestamp of a slot in a region file's bytes.
fn timestamp_of(bytes: &[u8], slot: usize) -> u32 {
    let at = SECTOR + slot * 4;
    u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap())
}

/// The chunk of a slot in region (0, 0).
fn chunk(slot: usize) -> ChunkPos {
    ChunkPos::new(
        i32::try_from(slot % 32).unwrap(),
        i32::try_from(slot / 32).unwrap(),
    )
}

/// A temporary folder with a region path `r.0.0.mca` in it.
fn temp_region() -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.0.0.mca");
    (dir, path)
}

fn open_rw(path: &Path) -> RegionFile {
    RegionFile::open(path, OpenMode::ReadWrite)
        .unwrap()
        .unwrap()
}

fn open_ro(path: &Path) -> RegionFile {
    RegionFile::open_read_only(path).unwrap().unwrap()
}

/// `Lz4Gen.java`'s pattern: `(byte) ((i * 7) % 13 + (i / 1000))`.
fn pattern(n: usize) -> Vec<u8> {
    (0..n)
        .map(|i| ((i * 7) % 13 + i / 1000).to_le_bytes()[0])
        .collect()
}

/// `Lz4Gen.java`'s xorshift32 bytes (incompressible).
fn xorshift32(n: usize, seed: u32) -> Vec<u8> {
    let mut x = seed;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x.to_le_bytes()[0]
        })
        .collect()
}

/// A small chunk-like NBT document.
fn chunk_nbt(pos: ChunkPos, filler: usize) -> Vec<u8> {
    let root = Compound::new()
        .with("DataVersion", 5023i32)
        .with("xPos", pos.x)
        .with("zPos", pos.z)
        .with("Status", "minecraft:full")
        .with("filler", Tag::ByteArray(vec![7; filler]));
    plank_nbt::to_file_bytes("", &root).unwrap()
}

/// Parses the NBT root a decompressed prefix starts with.
fn root_of(bytes: &[u8]) -> Result<Compound, plank_nbt::NbtError> {
    plank_nbt::from_file_prefix(bytes).map(|(_, root, _)| root)
}

/// Decompresses a record through the code under test, requiring no error.
fn decompress(record: &RawRecord) -> Vec<u8> {
    let (bytes, error) = record.decompress_prefix(MAX_DECOMPRESSED_BYTES);
    assert!(error.is_none(), "{error:?}");
    bytes
}

fn expect_corrupt(result: Result<Option<RawRecord>, RegionError>, pos: ChunkPos) -> String {
    match result {
        Err(RegionError::Corrupt { x, z, reason }) => {
            assert_eq!((x, z), (pos.x, pos.z));
            reason
        }
        other => panic!("{pos}: expected Corrupt, got {other:?}"),
    }
}

/// Files in a folder other than region files (`.mcc`, temporary files).
fn extra_files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| Path::new(name).extension().is_none_or(|e| e != "mca"))
        .collect();
    names.sort();
    names
}

// --- real data -----------------------------------------------------------------------------

#[test]
fn the_entities_region_reads_fully_and_stays_byte_identical() {
    let original = common::read_fixture("region/entities.r.0.0.mca").unwrap();
    assert_ne!(original.len() % SECTOR, 0, "the fixture is unpadded");
    let (dir, path) = temp_region();
    fs::write(&path, &original).unwrap();
    let on_disk = entries(&original);

    for mode in [OpenMode::ReadOnly, OpenMode::ReadWrite] {
        let mut region = RegionFile::open(&path, mode).unwrap().unwrap();
        let occupied = region.occupied();
        let expected: Vec<ChunkPos> = on_disk.keys().map(|&slot| chunk(slot)).collect();
        assert_eq!(occupied, expected);
        assert!(!occupied.is_empty());
        for pos in occupied {
            assert_eq!(region.slot_state(pos), SlotState::Present);
            let record = region.read(pos).unwrap().unwrap();
            assert_eq!(record.compression, 2);
            assert!(!record.external);
            let nbt = decompress(&record);
            // A second, independent decoder agrees.
            assert_eq!(common::decompress(2, &record.bytes).unwrap(), nbt);
            let root = root_of(&nbt).unwrap();
            assert_eq!(root.int("DataVersion"), Some(5023));
            assert_eq!(root.int_array("Position"), Some(&[pos.x, pos.z][..]));
            assert!(root.list("Entities").is_some());
        }
        // The cleared slot (1, 1) is empty and keeps its timestamp.
        assert_eq!(region.slot_state(ChunkPos::new(1, 1)), SlotState::Empty);
        assert!(region.read(ChunkPos::new(1, 1)).unwrap().is_none());
        assert_eq!(region.timestamp(ChunkPos::new(1, 1)), TIME);
        assert!(!region.written());
        region.sync().unwrap();
        region.close().unwrap();
        assert_eq!(fs::read(&path).unwrap(), original, "{mode:?}");
    }
    assert!(extra_files(dir.path()).is_empty());
}

#[test]
fn the_four_compression_records_decode_to_equal_nbt() {
    let names = ["gzip", "zlib", "none", "lz4"];
    let mut roots = Vec::new();
    let (_dir, path) = temp_region();
    let mut region = open_rw(&path);
    for (i, name) in names.iter().enumerate() {
        let bytes = common::read_fixture(&format!("chunks/compression/{name}.full.0.0")).unwrap();
        let parts = common::split_record(&bytes).unwrap();
        assert_eq!(usize::from(parts.compression), i + 1, "{name}");
        let compression = RegionCompression::from_id(parts.compression).unwrap();

        // Straight from the record...
        let (nbt, error) = compression.decompress_prefix(parts.payload, MAX_DECOMPRESSED_BYTES);
        assert!(error.is_none(), "{name}: {error:?}");
        if parts.compression <= 3 {
            assert_eq!(
                common::decompress(parts.compression, parts.payload).unwrap(),
                nbt
            );
        }
        // ... and through a region file.
        let pos = ChunkPos::new(i32::try_from(i).unwrap(), 0);
        region.write(pos, compression, parts.payload, TIME).unwrap();
        let stored = region.read(pos).unwrap().unwrap();
        assert_eq!(stored.compression, parts.compression);
        assert_eq!(stored.bytes, parts.payload);
        assert_eq!(decompress(&stored), nbt);

        let mut root = root_of(&nbt).unwrap();
        assert_eq!(root.int("DataVersion"), Some(5023), "{name}");
        assert_eq!(root.string("Status"), Some("minecraft:full"), "{name}");
        // Four servers, so the clocks differ (ignored across servers by the comparison policy).
        root.remove("LastUpdate");
        root.remove("InhabitedTime");
        roots.push(root);
    }
    region.close().unwrap();
    for (name, root) in names.iter().zip(&roots).skip(1) {
        assert_eq!(root, &roots[0], "{name} differs from gzip");
    }
}

#[test]
fn lz4java_vectors_decode() {
    let stream = common::read_fixture("lz4/lz4java_200000.lz4b").unwrap();
    let (out, error) = lz4block_decompress_prefix(&stream, MAX_DECOMPRESSED_BYTES);
    assert!(error.is_none(), "{error:?}");
    assert_eq!(out, pattern(200_000));

    // The RAW block (token 0x16) of an incompressible 64 KiB block, then an LZ4 block.
    let raw_stream = common::read_fixture("lz4/lz4java_raw.lz4b").unwrap();
    let mut input = xorshift32(65_536, 0x1234_5678);
    input.extend_from_slice(&pattern(4464));
    assert_eq!(raw_stream[8], 0x16);
    let (out, error) = lz4block_decompress_prefix(&raw_stream, MAX_DECOMPRESSED_BYTES);
    assert!(error.is_none(), "{error:?}");
    assert_eq!(out, input);

    // Plank's encoder writes the raw block exactly as lz4-java does (header and bytes)...
    let ours = lz4block_compress(&input);
    assert_eq!(ours[..21 + 65_536], raw_stream[..21 + 65_536]);
    // ... and the same block lengths and checksums for the compressible input.
    let ours = lz4block_compress(&pattern(200_000));
    let headers = |s: &[u8]| {
        let mut at = 0;
        let mut out = Vec::new();
        while at + 21 <= s.len() {
            let compressed = u32::from_le_bytes(s[at + 9..at + 13].try_into().unwrap()) as usize;
            out.push((s[at + 8], s[at + 13..at + 21].to_vec()));
            at += 21 + compressed;
        }
        out
    };
    assert_eq!(headers(&ours), headers(&stream));
}

#[test]
fn lz4java_damage_is_detected() {
    let stream = common::read_fixture("lz4/lz4java_200000.lz4b").unwrap();
    let first = 21 + u32::from_le_bytes(stream[9..13].try_into().unwrap()) as usize;

    // A bad checksum in the second block: the first block is all that is delivered.
    let mut bad = stream.clone();
    bad[first + 17] ^= 0x01;
    let (out, error) = lz4block_decompress_prefix(&bad, MAX_DECOMPRESSED_BYTES);
    assert!(error.unwrap().to_string().contains("checksum"));
    assert_eq!(out, pattern(200_000)[..65_536]);

    // A damaged byte of compressed data fails the checksum (or the LZ4 decoder).
    let mut bad = stream.clone();
    bad[first + 60] ^= 0x10;
    let (out, error) = lz4block_decompress_prefix(&bad, MAX_DECOMPRESSED_BYTES);
    assert!(error.is_some());
    assert_eq!(out.len(), 65_536);

    // The RAW block's checksum is verified too.
    let mut raw = common::read_fixture("lz4/lz4java_raw.lz4b").unwrap();
    raw[21 + 100] ^= 0xff;
    let (out, error) = lz4block_decompress_prefix(&raw, MAX_DECOMPRESSED_BYTES);
    assert!(error.is_some());
    assert!(out.is_empty());
}

#[test]
fn errors_after_a_complete_root_keep_the_root_and_a_truncated_root_does_not() {
    let read = |name: &str| {
        let bytes = common::read_fixture(&format!("chunks/compression/{name}.full.0.0")).unwrap();
        common::split_record(&bytes).unwrap().payload.to_vec()
    };
    // The root each undamaged record holds (the four come from four servers).
    let expected = |compression: RegionCompression| {
        let name = match compression {
            RegionCompression::Gzip => "gzip",
            RegionCompression::Zlib => "zlib",
            RegionCompression::None => "none",
            RegionCompression::Lz4 => "lz4",
        };
        let (bytes, error) = compression.decompress_prefix(&read(name), MAX_DECOMPRESSED_BYTES);
        assert!(error.is_none());
        root_of(&bytes).unwrap()
    };

    let mut zlib = read("zlib");
    let last = zlib.len() - 1;
    zlib[last] ^= 0x5a; // Adler-32
    let mut gzip = read("gzip");
    let crc = gzip.len() - 8;
    gzip[crc] ^= 0x5a; // CRC-32
    let mut lz4 = read("lz4");
    let end_magic = lz4.len() - 21;
    assert_eq!(&lz4[end_magic..end_magic + 9], b"LZ4Block\x16");
    lz4[end_magic] = b'X'; // the end mark's magic
    let mut lz4_checksum = read("lz4");
    let end_check = lz4_checksum.len() - 4;
    lz4_checksum[end_check] = 1; // the end mark's checksum
    let zlib_no_trailer = {
        let full = read("zlib");
        full[..full.len() - 4].to_vec()
    };

    let (_dir, path) = temp_region();
    let mut region = open_rw(&path);
    let cases = [
        ("Adler-32", RegionCompression::Zlib, zlib),
        ("CRC-32", RegionCompression::Gzip, gzip),
        ("LZ4 end mark magic", RegionCompression::Lz4, lz4),
        (
            "LZ4 end mark checksum",
            RegionCompression::Lz4,
            lz4_checksum,
        ),
        ("zlib trailer cut", RegionCompression::Zlib, zlib_no_trailer),
    ];
    for (i, (what, compression, payload)) in cases.into_iter().enumerate() {
        let expected = expected(compression);
        let pos = ChunkPos::new(i32::try_from(i).unwrap(), 5);
        region.write(pos, compression, &payload, TIME).unwrap();
        let record = region.read(pos).unwrap().unwrap();
        let (bytes, error) = record.decompress_prefix(MAX_DECOMPRESSED_BYTES);
        assert!(error.is_some(), "{what}: the damage is reported");
        let root = root_of(&bytes).unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!(root, expected, "{what}");
        assert_eq!(root.int("DataVersion"), Some(5023), "{what}");
    }

    // A root cut in half does not parse, with or without a decompression error.
    for (what, compression) in [
        ("zlib", RegionCompression::Zlib),
        ("gzip", RegionCompression::Gzip),
        ("lz4", RegionCompression::Lz4),
        ("none", RegionCompression::None),
    ] {
        let payload = read(what);
        let cut = &payload[..payload.len() / 2];
        let (bytes, _) = compression.decompress_prefix(cut, MAX_DECOMPRESSED_BYTES);
        assert!(
            root_of(&bytes).is_err(),
            "{what}: a truncated root must not parse"
        );
    }
    region.close().unwrap();
}

// --- writing -------------------------------------------------------------------------------

#[test]
fn oversized_chunks_go_to_an_external_file_behind_a_stub() {
    let (dir, path) = temp_region();
    let pos = ChunkPos::new(5, 7);
    let slot = 5 + 7 * 32;
    let big = xorshift32(1_100_000, 99); // 5 + 1.1 MB > 255 sectors
    let mut region = open_rw(&path);
    region
        .write(pos, RegionCompression::Zlib, &big, TIME)
        .unwrap();
    let record = region.read(pos).unwrap().unwrap();
    assert!(record.external);
    assert_eq!(record.compression, 2);
    assert_eq!(record.bytes, big);
    region.close().unwrap();

    let bytes = fs::read(&path).unwrap();
    let (sector, count) = entries(&bytes)[&slot];
    assert_eq!(count, 1);
    assert_eq!(
        bytes[sector * SECTOR..sector * SECTOR + 5],
        [0, 0, 0, 1, 0x82]
    );
    let mcc = dir.path().join("c.5.7.mcc");
    assert_eq!(fs::read(&mcc).unwrap(), big);
    assert_eq!(extra_files(dir.path()), ["c.5.7.mcc"]);
    assert_eq!(bytes.len() % SECTOR, 0);

    // Just below the threshold stays internal: 5 + payload = 255 sectors.
    let mut region = open_rw(&path);
    let edge = vec![1u8; 255 * SECTOR - 5];
    region
        .write(ChunkPos::new(0, 0), RegionCompression::None, &edge, TIME)
        .unwrap();
    assert!(!region.read(ChunkPos::new(0, 0)).unwrap().unwrap().external);
    assert_eq!(extra_files(dir.path()), ["c.5.7.mcc"]);

    // A smaller rewrite goes back inside the region and deletes the `.mcc`.
    let small = chunk_nbt(pos, 10);
    region
        .write(pos, RegionCompression::None, &small, TIME + 1)
        .unwrap();
    assert!(!mcc.exists());
    let record = region.read(pos).unwrap().unwrap();
    assert!(!record.external);
    assert_eq!(record.bytes, small);
    assert_eq!(region.timestamp(pos), TIME + 1);
    region.close().unwrap();
    assert!(extra_files(dir.path()).is_empty());

    // Clearing an external chunk deletes its `.mcc` as well.
    let mut region = open_rw(&path);
    region
        .write(pos, RegionCompression::None, &big, TIME)
        .unwrap();
    assert!(mcc.exists());
    region.clear(pos, TIME + 2).unwrap();
    assert!(!mcc.exists());
    assert!(region.read(pos).unwrap().is_none());
    assert_eq!(region.timestamp(pos), TIME + 2);
    region.close().unwrap();
}

#[test]
fn an_interrupted_move_to_an_external_file_leaves_a_valid_copy() {
    let pos = ChunkPos::new(3, 4);
    let old = chunk_nbt(pos, 100);
    let big = xorshift32(1_100_000, 7);

    for (step, survivor_is_new) in [
        (WriteStep::RecordWritten, false),
        (WriteStep::ExternalCommitted, false),
        (WriteStep::HeaderWritten, true),
    ] {
        let (dir, path) = temp_region();
        let mut region = open_rw(&path);
        region
            .write(pos, RegionCompression::None, &old, TIME)
            .unwrap();
        region.close().unwrap();

        open_rw(&path)
            .crash_during_write(pos, RegionCompression::None, &big, TIME + 1, step)
            .unwrap();

        let mut region = open_ro(&path);
        let record = region.read(pos).unwrap().unwrap();
        if survivor_is_new {
            assert!(record.external, "{step:?}");
            assert_eq!(record.bytes, big, "{step:?}");
        } else {
            assert!(!record.external, "{step:?}");
            assert_eq!(record.bytes, old, "{step:?}");
        }
        let mcc = dir.path().join("c.3.4.mcc");
        assert_eq!(mcc.exists(), step != WriteStep::RecordWritten, "{step:?}");
        drop(region);

        // The next internal write removes whatever `.mcc` was left behind.
        let mut region = open_rw(&path);
        region
            .write(pos, RegionCompression::None, &old, TIME + 2)
            .unwrap();
        assert!(!mcc.exists(), "{step:?}");
        assert_eq!(region.read(pos).unwrap().unwrap().bytes, old);
        region.close().unwrap();
    }

    // Interrupted the other way (external -> internal) after the header: the internal copy
    // is served and the stale `.mcc` is ignored.
    let (dir, path) = temp_region();
    let mut region = open_rw(&path);
    region
        .write(pos, RegionCompression::None, &big, TIME)
        .unwrap();
    region.close().unwrap();
    open_rw(&path)
        .crash_during_write(
            pos,
            RegionCompression::None,
            &old,
            TIME + 1,
            WriteStep::HeaderWritten,
        )
        .unwrap();
    let mut region = open_ro(&path);
    let record = region.read(pos).unwrap().unwrap();
    assert!(!record.external);
    assert_eq!(record.bytes, old);
    assert!(dir.path().join("c.3.4.mcc").exists());
}

#[test]
fn an_interrupted_external_rewrite_with_a_new_compression_keeps_a_readable_copy() {
    let pos = ChunkPos::new(6, 7);
    let old_raw = xorshift32(1_100_000, 11);
    let new_raw = xorshift32(1_100_000, 23);
    // The old copy is external and LZ4; the rewrite arrives deflated. The stub in the
    // header names the compression, so the payload in the `.mcc` must stay readable
    // under the old stub at every stopping point.
    let old_packed = RegionCompression::Lz4.compress(&old_raw).unwrap();
    let new_packed = RegionCompression::Zlib.compress(&new_raw).unwrap();
    let raw_of = |record: &RawRecord| {
        let compression = RegionCompression::from_id(record.compression).unwrap();
        let (raw, error) = compression.decompress_prefix(&record.bytes, MAX_DECOMPRESSED_BYTES);
        assert!(
            error.is_none(),
            "payload does not decode as {compression:?}"
        );
        raw
    };

    for (step, survivor_is_new) in [
        (WriteStep::RecordWritten, false),
        (WriteStep::ExternalCommitted, true),
        (WriteStep::HeaderWritten, true),
    ] {
        let (dir, path) = temp_region();
        let mut region = open_rw(&path);
        region
            .write(pos, RegionCompression::Lz4, &old_packed, TIME)
            .unwrap();
        region.close().unwrap();

        open_rw(&path)
            .crash_during_write(pos, RegionCompression::Zlib, &new_packed, TIME + 1, step)
            .unwrap();

        let mut region = open_ro(&path);
        let record = region.read(pos).unwrap().unwrap();
        assert!(record.external, "{step:?}");
        let expected = if survivor_is_new { &new_raw } else { &old_raw };
        assert_eq!(raw_of(&record).as_slice(), expected.as_slice(), "{step:?}");
        drop(region);
        assert!(dir.path().join("c.6.7.mcc").exists(), "{step:?}");
    }

    // A completed rewrite keeps the compression the stub already names: while the chunk
    // stays external the payload and the marker can never be paired across a codec
    // change, so no stopping point can misread it.
    let (_dir, path) = temp_region();
    let mut region = open_rw(&path);
    region
        .write(pos, RegionCompression::Lz4, &old_packed, TIME)
        .unwrap();
    region
        .write(pos, RegionCompression::Zlib, &new_packed, TIME + 1)
        .unwrap();
    let record = region.read(pos).unwrap().unwrap();
    assert!(record.external);
    assert_eq!(record.compression, RegionCompression::Lz4.id());
    assert_eq!(raw_of(&record), new_raw);
    region.close().unwrap();

    // Internal to external is the safe direction for a codec change: the old header
    // ignores the `.mcc` until it points at the new stub.
    let (_dir, path) = temp_region();
    let mut region = open_rw(&path);
    let small_packed = RegionCompression::Zlib
        .compress(&chunk_nbt(pos, 5))
        .unwrap();
    region
        .write(pos, RegionCompression::Zlib, &small_packed, TIME)
        .unwrap();
    region
        .write(pos, RegionCompression::Lz4, &old_packed, TIME + 1)
        .unwrap();
    let record = region.read(pos).unwrap().unwrap();
    assert!(record.external);
    assert_eq!(record.compression, RegionCompression::Lz4.id());
    assert_eq!(raw_of(&record), old_raw);
    region.close().unwrap();
}

#[test]
fn an_interrupted_internal_write_keeps_a_valid_copy() {
    let pos = ChunkPos::new(2, 3);
    let old = chunk_nbt(pos, 60);
    let new = chunk_nbt(pos, 120);
    for (step, survivor_is_new) in [
        (WriteStep::RecordWritten, false),
        (WriteStep::HeaderWritten, true),
    ] {
        let (_dir, path) = temp_region();
        let mut region = open_rw(&path);
        region
            .write(pos, RegionCompression::None, &old, TIME)
            .unwrap();
        region.close().unwrap();

        open_rw(&path)
            .crash_during_write(pos, RegionCompression::None, &new, TIME + 1, step)
            .unwrap();

        // The header on disk points at a complete record either way.
        let mut region = open_ro(&path);
        let record = region.read(pos).unwrap().unwrap();
        assert_eq!(
            record.bytes.as_slice(),
            if survivor_is_new {
                new.as_slice()
            } else {
                old.as_slice()
            },
            "{step:?}"
        );
        drop(region);

        // The region stays usable: the next write replaces the surviving copy.
        let mut region = open_rw(&path);
        region
            .write(pos, RegionCompression::None, &old, TIME + 2)
            .unwrap();
        assert_eq!(
            region.read(pos).unwrap().unwrap().bytes.as_slice(),
            old.as_slice(),
            "{step:?}"
        );
        region.close().unwrap();
    }
}

#[test]
fn new_sectors_are_allocated_before_old_ones_are_freed_first_fit() {
    let (_dir, path) = temp_region();
    let small = |n: usize| vec![u8::try_from(n).unwrap(); 100];
    let two_sectors = vec![9u8; SECTOR + 100];
    let [first, second, third, fourth, fifth] = [0, 1, 2, 3, 4];

    let mut region = open_rw(&path);
    region
        .write(chunk(first), RegionCompression::None, &small(1), TIME)
        .unwrap();
    region
        .write(chunk(second), RegionCompression::None, &small(2), TIME)
        .unwrap();
    // A same-size rewrite still moves: sector 2 is in use while the new copy is placed.
    region
        .write(chunk(first), RegionCompression::None, &small(3), TIME)
        .unwrap();
    // The freed sector 2 is the first fit for the next record.
    region
        .write(chunk(third), RegionCompression::None, &small(4), TIME)
        .unwrap();
    // A 2-sector record does not fit in any hole.
    region
        .write(chunk(fourth), RegionCompression::None, &two_sectors, TIME)
        .unwrap();
    // Clearing frees sector 3, which is reused.
    region.clear(chunk(second), TIME).unwrap();
    region
        .write(chunk(fifth), RegionCompression::None, &small(5), TIME)
        .unwrap();
    region.close().unwrap();

    let on_disk = entries(&fs::read(&path).unwrap());
    assert_eq!(
        on_disk.into_iter().collect::<Vec<_>>(),
        [
            (first, (4, 1)),
            (third, (2, 1)),
            (fourth, (5, 2)),
            (fifth, (3, 1))
        ]
    );
    let mut region = open_ro(&path);
    assert_eq!(region.read(chunk(first)).unwrap().unwrap().bytes, small(3));
    assert!(region.read(chunk(second)).unwrap().is_none());
    assert_eq!(region.read(chunk(third)).unwrap().unwrap().bytes, small(4));
    assert_eq!(
        region.read(chunk(fourth)).unwrap().unwrap().bytes,
        two_sectors
    );
    assert_eq!(region.read(chunk(fifth)).unwrap().unwrap().bytes, small(5));
}

#[test]
fn files_are_padded_on_close_only_after_a_write() {
    let original = common::read_fixture("region/entities.r.0.0.mca").unwrap();
    let (_dir, path) = temp_region();
    fs::write(&path, &original).unwrap();

    // Opened for writing but never written: untouched.
    let mut region = open_rw(&path);
    region.sync().unwrap();
    region.close().unwrap();
    assert_eq!(fs::read(&path).unwrap(), original);

    // Written: the record ends the file unpadded until close pads it.
    let pos = ChunkPos::new(20, 20);
    let mut region = open_rw(&path);
    region
        .write(pos, RegionCompression::None, &[1, 2, 3], TIME)
        .unwrap();
    assert!(region.written());
    region.sync().unwrap();
    let before_close = fs::read(&path).unwrap().len();
    assert_ne!(before_close % SECTOR, 0);
    region.close().unwrap();
    let padded = fs::read(&path).unwrap();
    assert_eq!(padded.len(), before_close.next_multiple_of(SECTOR));
    assert!(padded[before_close..].iter().all(|&b| b == 0));
    // Every other record is unchanged.
    let mut region = open_ro(&path);
    let mut original_region = {
        let copy = path.with_file_name("r.9.9.mca");
        fs::write(&copy, &original).unwrap();
        open_ro(&copy)
    };
    for other in original_region.occupied() {
        let other = ChunkPos::new(other.x - 9 * 32, other.z - 9 * 32);
        assert_eq!(
            region.read(other).unwrap(),
            original_region.read(other).unwrap()
        );
    }
    assert_eq!(region.read(pos).unwrap().unwrap().bytes, [1, 2, 3]);

    // An empty new file that is never written stays empty.
    let (_dir, fresh) = temp_region();
    open_rw(&fresh).close().unwrap();
    assert_eq!(fs::read(&fresh).unwrap().len(), 0);
}

// --- header validation ---------------------------------------------------------------------

#[test]
fn entries_that_cannot_point_at_data_are_cleared_unless_they_start_at_the_end() {
    let (_dir, path) = temp_region();
    let valid = record(3, b"valid");
    let original = Builder::new()
        .entry(0, 2, 1)
        .data(2, &valid)
        .entry(1, 1, 1) // overlaps the header
        .entry(2, 50, 1) // beyond the end of the file
        .entry(3, 3, 1) // starts exactly at the end of the file
        .timestamp(1, 11)
        .timestamp(2, 22)
        .len(3 * SECTOR)
        .write(&path);

    let mut region = open_rw(&path);
    for slot in [1, 2] {
        assert_eq!(
            region.slot_state(chunk(slot)),
            SlotState::Empty,
            "slot {slot}"
        );
        assert!(region.read(chunk(slot)).unwrap().is_none(), "slot {slot}");
    }
    // An entry at the very end is not cleared (R2 clears only `sector * 4096 > len`): it
    // extends past the end, so it is protected, and it reads as corrupt (R3).
    assert_eq!(region.slot_state(chunk(3)), SlotState::Protected);
    expect_corrupt(region.read(chunk(3)), chunk(3));
    assert!(matches!(
        region.write(chunk(3), RegionCompression::None, b"x", TIME),
        Err(RegionError::ProtectedSlot { .. })
    ));
    assert_eq!(region.occupied(), [chunk(0), chunk(3)]);
    // Opening changes nothing on disk.
    assert_eq!(fs::read(&path).unwrap(), original);

    region
        .write(chunk(4), RegionCompression::None, b"new", TIME)
        .unwrap();
    region.close().unwrap();
    let bytes = fs::read(&path).unwrap();
    let on_disk = entries(&bytes);
    assert_eq!(on_disk.keys().copied().collect::<Vec<_>>(), [0, 3, 4]);
    assert_eq!(on_disk[&0], (2, 1));
    assert_eq!(on_disk[&3], (3, 1));
    // Sector 3 stays reserved for the protected entry.
    assert_eq!(on_disk[&4], (4, 1));
    // Their timestamps are kept.
    assert_eq!(timestamp_of(&bytes, 1), 11);
    assert_eq!(timestamp_of(&bytes, 2), 22);
    assert_eq!(
        open_ro(&path).read(chunk(0)).unwrap().unwrap().bytes,
        b"valid"
    );
}

#[test]
fn a_zero_count_entry_at_the_end_of_the_file_is_protected() {
    let (_dir, path) = temp_region();
    let original = Builder::new()
        .entry(0, 2, 1)
        .data(2, &record(3, b"valid"))
        .entry(1, 3, 0)
        .len(3 * SECTOR)
        .write(&path);
    let mut region = open_rw(&path);
    assert_eq!(region.slot_state(chunk(1)), SlotState::Protected);
    expect_corrupt(region.read(chunk(1)), chunk(1));
    assert_eq!(fs::read(&path).unwrap(), original);
    region
        .write(chunk(2), RegionCompression::None, b"new", TIME)
        .unwrap();
    region.close().unwrap();
    let on_disk = entries(&fs::read(&path).unwrap());
    assert_eq!(on_disk[&1], (3, 0));
    assert_eq!(on_disk[&2], (4, 1));
}

#[test]
fn zero_count_entries_are_corrupt_protected_and_keep_their_sectors() {
    let (_dir, path) = temp_region();
    // Slot 5: sector 2, count 0, over a record of 5000 bytes (2 sectors). Slot 6 at sector 4.
    let hidden = record(2, &vec![0xab; 4999]);
    Builder::new()
        .entry(5, 2, 0)
        .data(2, &hidden)
        .entry(6, 4, 1)
        .data(4, &record(3, b"six"))
        .len(5 * SECTOR)
        .write(&path);

    for reopen in 0..2 {
        let mut region = open_rw(&path);
        let pos = chunk(5);
        assert_eq!(region.slot_state(pos), SlotState::Protected);
        assert!(expect_corrupt(region.read(pos), pos).contains("sector count of 0"));
        assert!(matches!(
            region.write(pos, RegionCompression::None, b"x", TIME),
            Err(RegionError::ProtectedSlot { x: 5, z: 0 })
        ));
        assert!(matches!(
            region.clear(pos, TIME),
            Err(RegionError::ProtectedSlot { .. })
        ));
        assert_eq!(region.occupied()[..2], [chunk(5), chunk(6)]);
        // Another slot is written: sectors 2 and 3 stay reserved.
        let other = chunk(7 + reopen);
        region
            .write(other, RegionCompression::None, b"other", TIME)
            .unwrap();
        region.close().unwrap();

        let bytes = fs::read(&path).unwrap();
        let on_disk = entries(&bytes);
        assert_eq!(on_disk[&5], (2, 0), "the entry is persisted unchanged");
        assert!(on_disk[&(7 + reopen)].0 >= 5);
        assert_eq!(bytes[2 * SECTOR..2 * SECTOR + hidden.len()], hidden[..]);
    }
    let on_disk = entries(&fs::read(&path).unwrap());
    assert_eq!(on_disk[&7], (5, 1));
    assert_eq!(on_disk[&8], (6, 1));

    // An implausible length reserves a single sector.
    let (_dir, path) = temp_region();
    Builder::new()
        .entry(5, 2, 0)
        .data(2, &[0xff, 0xff, 0xff, 0xff, 2])
        .entry(6, 4, 1)
        .data(4, &record(3, b"six"))
        .len(5 * SECTOR)
        .write(&path);
    let mut region = open_rw(&path);
    region
        .write(chunk(7), RegionCompression::None, b"seven", TIME)
        .unwrap();
    region.close().unwrap();
    assert_eq!(entries(&fs::read(&path).unwrap())[&7], (3, 1));
}

#[test]
fn a_saturated_count_is_recomputed_from_the_record() {
    let (_dir, path) = temp_region();
    // Count 255 over a 2-sector record that ends the (unpadded) file.
    let payload = vec![0x42; 5995];
    let stored = record(3, &payload);
    assert_eq!(stored.len(), 6000);
    Builder::new()
        .entry(10, 2, 255)
        .data(2, &stored)
        .write(&path);

    let mut region = open_rw(&path);
    assert_eq!(region.slot_state(chunk(10)), SlotState::Present);
    assert_eq!(region.read(chunk(10)).unwrap().unwrap().bytes, payload);
    // The record takes sectors 2 and 3, not 255 sectors.
    region
        .write(chunk(11), RegionCompression::None, b"eleven", TIME)
        .unwrap();
    // It can be rewritten, which frees its two sectors.
    region
        .write(chunk(10), RegionCompression::None, b"ten", TIME)
        .unwrap();
    region
        .write(chunk(12), RegionCompression::None, b"twelve", TIME)
        .unwrap();
    region.close().unwrap();
    let on_disk = entries(&fs::read(&path).unwrap());
    assert_eq!(on_disk[&11], (4, 1));
    assert_eq!(on_disk[&10], (5, 1));
    assert_eq!(on_disk[&12], (2, 1));
}

#[test]
fn overlapping_entries_are_protected_and_reserved_past_the_end() {
    let (_dir, path) = temp_region();
    let original = Builder::new()
        .entry(20, 2, 2) // [2, 4)
        .data(2, &record(3, b"twenty"))
        .entry(21, 3, 2) // [3, 5): overlaps slot 20
        .data(3, &record(3, b"twenty-one"))
        .entry(22, 6, 3) // [6, 9) in a 7-sector file: past the end
        .data(6, &record(3, b"twenty-two"))
        .len(7 * SECTOR)
        .write(&path);

    let protected = [
        (20, &b"twenty"[..]),
        (21, b"twenty-one"),
        (22, b"twenty-two"),
    ];
    let mut region = open_rw(&path);
    for (slot, payload) in protected {
        let pos = chunk(slot);
        assert_eq!(region.slot_state(pos), SlotState::Protected, "slot {slot}");
        // Protected but still readable.
        assert_eq!(
            region.read(pos).unwrap().unwrap().bytes,
            payload,
            "slot {slot}"
        );
        assert!(matches!(
            region.write(pos, RegionCompression::None, b"x", TIME),
            Err(RegionError::ProtectedSlot { .. })
        ));
    }
    // Sector 5 is free; 6..9 are reserved although the file ends at 7.
    region
        .write(chunk(23), RegionCompression::None, b"a", TIME)
        .unwrap();
    region
        .write(chunk(24), RegionCompression::None, b"b", TIME)
        .unwrap();
    region.close().unwrap();

    // After a reopen the overlapping pair is still protected. Slot 22's range now lies inside
    // the grown file and overlaps nothing, so it is an ordinary slot again.
    let mut region = open_rw(&path);
    for (slot, payload) in protected {
        let pos = chunk(slot);
        let expected = if slot == 22 {
            SlotState::Present
        } else {
            SlotState::Protected
        };
        assert_eq!(region.slot_state(pos), expected, "slot {slot}");
        assert_eq!(
            region.read(pos).unwrap().unwrap().bytes,
            payload,
            "slot {slot}"
        );
    }
    region.close().unwrap();
    let bytes = fs::read(&path).unwrap();
    let on_disk = entries(&bytes);
    assert_eq!(on_disk[&20], (2, 2));
    assert_eq!(on_disk[&21], (3, 2));
    assert_eq!(on_disk[&22], (6, 3));
    assert_eq!(on_disk[&23], (5, 1));
    assert_eq!(on_disk[&24], (9, 1));
    // The protected sectors were never touched (sector 5 now holds slot 23).
    assert_eq!(
        bytes[2 * SECTOR..5 * SECTOR],
        original[2 * SECTOR..5 * SECTOR]
    );
    assert_eq!(
        bytes[6 * SECTOR..7 * SECTOR],
        original[6 * SECTOR..7 * SECTOR]
    );
}

// --- reading -------------------------------------------------------------------------------

#[test]
fn unreadable_records_are_corrupt_never_missing() {
    let (dir, path) = temp_region();
    let mut long = record(3, b"short");
    long[..4].copy_from_slice(&10_000u32.to_be_bytes());
    Builder::new()
        .entry(30, 2, 1) // length 10000 in a 1-sector record
        .data(2, &long)
        .entry(31, 3, 1) // length 0
        .data(3, &[0, 0, 0, 0, 2])
        .entry(32, 4, 1) // custom compression 127
        .data(4, &record(127, b"\x00\x05plank"))
        .entry(33, 5, 1) // unknown compression 9
        .data(5, &record(9, b"nine"))
        .entry(34, 6, 1) // external without its .mcc
        .data(6, &[0, 0, 0, 1, 0x82])
        .entry(35, 7, 1) // external with an unknown compression
        .data(7, &[0, 0, 0, 1, 0x89])
        .entry(36, 8, 1) // external with a .mcc (and a stray internal stream)
        .data(8, &record(0x83, b"stray"))
        .entry(37, 9, 1) // only 3 bytes before the end of the file
        .data(9, &[0, 0, 0])
        .write(&path);
    fs::write(dir.path().join("c.3.1.mcc"), b"ext").unwrap(); // slot 35
    fs::write(dir.path().join("c.4.1.mcc"), b"external payload").unwrap(); // slot 36

    let mut region = open_ro(&path);
    for (slot, needle) in [
        (30, "truncated"),
        (31, "stream is missing"),
        (32, "127"),
        (33, "9"),
        (34, "missing"),
        (35, "9"),
        (37, "truncated"),
    ] {
        let reason = expect_corrupt(region.read(chunk(slot)), chunk(slot));
        assert!(reason.contains(needle), "slot {slot}: {reason}");
        // Corrupt records are still "there": the slot is not empty.
        assert_ne!(region.slot_state(chunk(slot)), SlotState::Empty);
    }
    let external = region.read(chunk(36)).unwrap().unwrap();
    assert!(external.external);
    assert_eq!(external.compression, 3);
    assert_eq!(external.bytes, b"external payload");
}

#[test]
fn a_directory_at_the_region_path_is_an_io_error() {
    let (dir, path) = temp_region();
    fs::create_dir(&path).unwrap();
    for mode in [OpenMode::ReadOnly, OpenMode::ReadWrite] {
        match RegionFile::open(&path, mode) {
            Err(RegionError::Io(_)) => {}
            other => panic!("{mode:?}: {other:?}"),
        }
    }
    assert!(path.is_dir());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn reads_never_create_or_modify_files() {
    let dir = tempfile::tempdir().unwrap();
    let region_dir = dir.path().join("region");
    let path = region_dir.join("r.0.0.mca");
    assert!(RegionFile::open_read_only(&path).unwrap().is_none());
    assert!(
        RegionFile::open(&path, OpenMode::ReadOnly)
            .unwrap()
            .is_none()
    );
    assert!(!region_dir.exists());

    // A read-only file refuses writes and clears and is left as it was.
    fs::create_dir(&region_dir).unwrap();
    let original = Builder::new()
        .entry(0, 2, 1)
        .data(2, &record(3, b"zero"))
        .write(&path);
    let mut region = open_ro(&path);
    assert!(matches!(
        region.write(chunk(1), RegionCompression::None, b"x", TIME),
        Err(RegionError::Io(_))
    ));
    assert!(matches!(
        region.clear(chunk(0), TIME),
        Err(RegionError::Io(_))
    ));
    region.mark_corrupt(chunk(0));
    assert_eq!(region.read(chunk(0)).unwrap().unwrap().bytes, b"zero");
    region.sync().unwrap();
    region.close().unwrap();
    assert_eq!(fs::read(&path).unwrap(), original);

    // Opening for writing creates the folder and the file (and nothing else).
    let other = dir.path().join("new").join("region").join("r.1.1.mca");
    let region = open_rw(&other);
    assert!(region.occupied().is_empty());
    region.close().unwrap();
    assert!(other.is_file());
}

#[test]
fn slots_found_unreadable_are_protected_until_closed() {
    let (_dir, path) = temp_region();
    let mut region = open_rw(&path);
    region
        .write(chunk(0), RegionCompression::None, b"zero", TIME)
        .unwrap();
    region.mark_corrupt(chunk(0));
    region.mark_corrupt(chunk(1)); // empty: nothing to protect
    assert_eq!(region.slot_state(chunk(0)), SlotState::Protected);
    assert_eq!(region.slot_state(chunk(1)), SlotState::Empty);
    assert!(matches!(
        region.write(chunk(0), RegionCompression::None, b"x", TIME),
        Err(RegionError::ProtectedSlot { x: 0, z: 0 })
    ));
    assert!(matches!(
        region.clear(chunk(0), TIME),
        Err(RegionError::ProtectedSlot { .. })
    ));
    // Its sector is not reused.
    region
        .write(chunk(1), RegionCompression::None, b"one", TIME)
        .unwrap();
    region.close().unwrap();
    let on_disk = entries(&fs::read(&path).unwrap());
    assert_eq!(on_disk[&0], (2, 1));
    assert_eq!(on_disk[&1], (3, 1));
    // The protection is in memory only.
    let mut region = open_rw(&path);
    assert_eq!(region.slot_state(chunk(0)), SlotState::Present);
    region
        .write(chunk(0), RegionCompression::None, b"zero again", TIME)
        .unwrap();
    region.close().unwrap();
}

#[test]
fn too_large_chunks_are_refused_and_keep_the_old_copy() {
    let (_dir, path) = temp_region();
    let mut region = open_rw(&path);
    region
        .write(chunk(0), RegionCompression::None, b"old", TIME)
        .unwrap();
    let huge = vec![0u8; plank_anvil::region::MAX_COMPRESSED_BYTES + 1];
    match region.write(chunk(0), RegionCompression::None, &huge, TIME) {
        Err(RegionError::TooLarge { x: 0, z: 0, bytes }) => assert_eq!(bytes, huge.len()),
        other => panic!("{other:?}"),
    }
    assert_eq!(region.read(chunk(0)).unwrap().unwrap().bytes, b"old");
    region.close().unwrap();
}

#[test]
fn positions_outside_region_zero_use_absolute_coordinates() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.-1.2.mca");
    let pos = ChunkPos::new(-3, 70);
    let mut region = open_rw(&path);
    region
        .write(
            pos,
            RegionCompression::Lz4,
            &lz4block_compress(b"far"),
            TIME,
        )
        .unwrap();
    assert_eq!(region.occupied(), [pos]);
    let record = region.read(pos).unwrap().unwrap();
    assert_eq!(decompress(&record), b"far");
    region.close().unwrap();
    // The slot is (-3 & 31) + (70 & 31) * 32 = 29 + 6 * 32.
    assert!(entries(&fs::read(&path).unwrap()).contains_key(&(29 + 6 * 32)));
}

// --- operation sequences -------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Op {
    Write {
        slot: usize,
        len: usize,
        seed: u32,
        incompressible: bool,
        compression: RegionCompression,
    },
    Clear {
        slot: usize,
    },
    Reopen,
}

fn op() -> impl Strategy<Value = Op> {
    let len = prop_oneof![
        6 => 0usize..12_000,
        3 => 12_000usize..300_000,
        2 => 1_000_000usize..1_200_000,
    ];
    let compression = prop_oneof![
        Just(RegionCompression::Gzip),
        Just(RegionCompression::Zlib),
        Just(RegionCompression::None),
        Just(RegionCompression::Lz4),
    ];
    prop_oneof![
        8 => (0usize..6, len, any::<u32>(), any::<bool>(), compression).prop_map(
            |(slot, len, seed, incompressible, compression)| Op::Write {
                slot,
                len,
                seed,
                incompressible,
                compression,
            }
        ),
        2 => (0usize..6).prop_map(|slot| Op::Clear { slot }),
        1 => Just(Op::Reopen),
    ]
}

/// Checks the file against the model: entries never overlap, stay after the header and
/// inside the file, external records have their `.mcc`, and every slot reads back.
fn check_against_model(
    region: &mut RegionFile,
    path: &Path,
    model: &BTreeMap<usize, Vec<u8>>,
) -> Result<(), TestCaseError> {
    let bytes = fs::read(path).unwrap();
    let on_disk = entries(&bytes);
    let mut ranges: Vec<(usize, usize)> = on_disk.values().map(|&(s, c)| (s, s + c)).collect();
    ranges.sort_unstable();
    for pair in ranges.windows(2) {
        prop_assert!(pair[0].1 <= pair[1].0, "overlap: {:?}", pair);
    }
    for &(start, end) in &ranges {
        prop_assert!(start >= 2);
        prop_assert!(end <= bytes.len().div_ceil(SECTOR));
    }
    prop_assert_eq!(
        on_disk.keys().copied().collect::<Vec<_>>(),
        model.keys().copied().collect::<Vec<_>>()
    );
    let dir = path.parent().unwrap();
    for slot in 0..6 {
        let pos = chunk(slot);
        let mcc = dir.join(format!("c.{}.{}.mcc", pos.x, pos.z));
        match (model.get(&slot), region.read(pos).unwrap()) {
            (None, None) => prop_assert!(!mcc.exists()),
            (Some(raw), Some(record)) => {
                prop_assert_eq!(record.external, mcc.exists());
                let (out, error) = record.decompress_prefix(MAX_DECOMPRESSED_BYTES);
                prop_assert!(error.is_none());
                prop_assert_eq!(&out, raw);
            }
            (expected, got) => {
                return Err(TestCaseError::fail(format!(
                    "slot {slot}: expected {:?} bytes, read {:?}",
                    expected.map(Vec::len),
                    got.map(|r| r.bytes.len())
                )));
            }
        }
    }
    // No temporary file is left behind.
    prop_assert!(
        extra_files(dir)
            .iter()
            .all(|name| Path::new(name).extension().is_some_and(|e| e == "mcc"))
    );
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn write_rewrite_and_clear_sequences_stay_consistent(ops in proptest::collection::vec(op(), 1..12)) {
        let (_dir, path) = temp_region();
        let mut model: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
        let mut region = open_rw(&path);
        let mut last_len = 0;
        for (time, op) in (TIME..).zip(ops) {
            match op {
                Op::Write { slot, len, seed, incompressible, compression } => {
                    let raw = if incompressible { xorshift32(len, seed | 1) } else { pattern(len) };
                    let packed = compression.compress(&raw).unwrap();
                    region.write(chunk(slot), compression, &packed, time).unwrap();
                    prop_assert_eq!(region.timestamp(chunk(slot)), time);
                    model.insert(slot, raw);
                }
                Op::Clear { slot } => {
                    region.clear(chunk(slot), time).unwrap();
                    model.remove(&slot);
                }
                Op::Reopen => {
                    let written = region.written();
                    region.close().unwrap();
                    let len = fs::metadata(&path).unwrap().len();
                    if written {
                        prop_assert_eq!(len % 4096, 0);
                    }
                    region = open_rw(&path);
                }
            }
            let len = fs::metadata(&path).unwrap().len();
            prop_assert!(len >= last_len, "the file shrank from {} to {}", last_len, len);
            last_len = len;
            check_against_model(&mut region, &path, &model)?;
        }
        region.close().unwrap();
        let mut reopened = open_ro(&path);
        check_against_model(&mut reopened, &path, &model)?;
    }
}
