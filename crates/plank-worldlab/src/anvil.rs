//! An independent, minimal Anvil region reader.
//!
//! Written for the world lab only and deliberately **not shared** with Plank's own Anvil code
//! (milestone M3): reading Plank's output with Plank's reader would test the writer against
//! itself. Layout (all integers big-endian unless noted):
//!
//! * header: 1024 × u32 locations (`sector << 8 | count`, 0 = absent), 1024 × i32 timestamps;
//!   4096-byte sectors, sectors 0 and 1 reserved; chunk index `(x & 31) + (z & 31) * 32`;
//! * record at `sector * 4096`: u32 length (including the compression byte), u8 compression
//!   (bit 7: payload in `c.<x>.<z>.mcc` next to the region file), `length - 1` payload bytes;
//!   bytes after the length are stale and must be ignored;
//! * compression: 1 gzip, 2 zlib, 3 none, 4 LZ4 (lz4-java `LZ4Block` framing: per block the
//!   magic `LZ4Block`, token `method | level` (0x10 raw, 0x20 LZ4), compressed and
//!   decompressed lengths and the xxHash32 (seed `0x9747B28C`, masked `0x0FFFFFFF`) of the
//!   decompressed bytes, all little-endian; an empty block ends the stream), 127 custom
//!   (unsupported: treat as unreadable);
//! * payload: file-form NBT with an unnamed root compound (`plank_nbt::from_file_bytes`).
//!
//! 26.3 stores dimensions under `<world>/dimensions/<namespace>/<path>/region`.
//!
//! Validation follows the vanilla reader where it is strict and is stricter where vanilla
//! silently treats a bad record as "absent" (the point is to notice writer bugs): a location
//! must have `sector >= 2`, `count > 0` and its record inside the file; the record length
//! must be at least 1 and fit in its sectors (except `count == 255`, which Paper recomputes
//! from the length for Spigot compatibility) and in the file. A region file shorter than its
//! header (vanilla: "truncated header") reads the missing entries as absent.
//!
//! **Owner: WP-B.**

mod lz4;

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use flate2::read::{MultiGzDecoder, ZlibDecoder};
use plank_nbt::Compound;

pub use self::lz4::{lz4_block_decompress, xxhash32};
use crate::model::ChunkCoord;
use crate::settings::OVERWORLD;

/// Bytes per sector.
pub const SECTOR_BYTES: usize = 4096;
/// Seed of lz4-java's block checksum.
pub const LZ4_BLOCK_SEED: u32 = 0x9747_B28C;
/// Chunks per region file.
pub const REGION_CHUNKS: usize = 1024;
/// Largest decompressed chunk accepted (Paper's limit is 500 MiB compressed; a world lab
/// chunk is a few KiB to a few hundred KiB).
pub const MAX_CHUNK_BYTES: u64 = 512 << 20;
/// The `custom` compression id (an identifier-named codec; vanilla supports none).
const CUSTOM_COMPRESSION: u8 = 127;
/// Bit 7 of the compression byte: the payload is in `c.<x>.<z>.mcc`.
const EXTERNAL_FLAG: u8 = 0x80;

/// Chunk payload compression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    /// 1: RFC 1952.
    Gzip,
    /// 2: RFC 1950 (vanilla's default).
    Zlib,
    /// 3: uncompressed.
    None,
    /// 4: lz4-java `LZ4Block` stream.
    Lz4,
}

impl Compression {
    /// The compression with this id (the external flag already removed).
    pub const fn from_id(id: u8) -> Option<Self> {
        match id {
            1 => Some(Self::Gzip),
            2 => Some(Self::Zlib),
            3 => Some(Self::None),
            4 => Some(Self::Lz4),
            _ => None,
        }
    }

    /// The on-disk id.
    pub const fn id(self) -> u8 {
        match self {
            Self::Gzip => 1,
            Self::Zlib => 2,
            Self::None => 3,
            Self::Lz4 => 4,
        }
    }
}

/// A region file held in memory.
#[derive(Debug, Clone)]
pub struct RegionFile {
    region: (i32, i32),
    bytes: Vec<u8>,
    external_dir: Option<PathBuf>,
}

impl RegionFile {
    /// Reads `r.<x>.<z>.mca` (the region coordinates come from the file name).
    pub fn open(path: &Path) -> Result<Self> {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .with_context(|| format!("region file name of {}", path.display()))?;
        let region = parse_region_name(name)
            .with_context(|| format!("`{name}` is not named r.<x>.<z>.mca"))?;
        let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        Ok(Self::from_bytes(
            region,
            bytes,
            path.parent().map(Path::to_path_buf),
        ))
    }

    /// A region from bytes; `external_dir` is where `.mcc` files would be.
    pub fn from_bytes(region: (i32, i32), bytes: Vec<u8>, external_dir: Option<PathBuf>) -> Self {
        Self {
            region,
            bytes,
            external_dir,
        }
    }

    /// Region coordinates.
    pub fn region(&self) -> (i32, i32) {
        self.region
    }

    /// Chunks with a non-zero location entry.
    pub fn chunks(&self) -> Vec<ChunkCoord> {
        (0..REGION_CHUNKS)
            .filter(|&index| self.location(index) != 0)
            .map(|index| self.coord(index))
            .collect()
    }

    /// Reads and decodes one chunk: `Ok(None)` if absent, `Err` if the record or its payload
    /// is invalid.
    pub fn read_chunk(&self, pos: ChunkCoord) -> Result<Option<Compound>> {
        ensure!(
            pos.region() == self.region,
            "chunk {pos} is not in region {:?}",
            self.region
        );
        let Some((compression, payload)) = self.record(pos)? else {
            return Ok(None);
        };
        let raw = decompress(compression, &payload)
            .with_context(|| format!("chunk {pos}: {compression:?} payload"))?;
        let (_root_name, root) =
            plank_nbt::from_file_bytes(&raw).with_context(|| format!("chunk {pos}: NBT"))?;
        Ok(Some(root))
    }

    /// The compression and the (still compressed) payload of a chunk, read from the region
    /// or its external `.mcc` file.
    fn record(&self, pos: ChunkCoord) -> Result<Option<(Compression, Vec<u8>)>> {
        let location = self.location(pos.region_index());
        if location == 0 {
            return Ok(None);
        }
        let sector = usize::try_from(location >> 8)?;
        let count = usize::try_from(location & 0xFF)?;
        let file_len = self.bytes.len();
        ensure!(
            sector >= 2,
            "chunk {pos}: location sector {sector} inside the header"
        );
        ensure!(count > 0, "chunk {pos}: location with 0 sectors");
        let start = sector * SECTOR_BYTES;
        ensure!(
            start + 5 <= file_len,
            "chunk {pos}: record at sector {sector} is outside the file ({file_len} bytes)"
        );
        let length = usize::try_from(be_u32(&self.bytes[start..]))?;
        ensure!(length >= 1, "chunk {pos}: record length 0");
        ensure!(
            count == 255 || 4 + length <= count * SECTOR_BYTES,
            "chunk {pos}: record length {length} exceeds its {count} sectors"
        );
        ensure!(
            start + 4 + length <= file_len,
            "chunk {pos}: record length {length} runs past the end of the file"
        );
        let id = self.bytes[start + 4];
        let compression = compression_of(id & !EXTERNAL_FLAG)
            .with_context(|| format!("chunk {pos}: compression byte {id:#04x}"))?;
        let payload = if id & EXTERNAL_FLAG == 0 {
            self.bytes[start + 5..start + 4 + length].to_vec()
        } else {
            let dir = self
                .external_dir
                .as_deref()
                .with_context(|| format!("chunk {pos}: external payload without a directory"))?;
            let path = dir.join(format!("c.{}.{}.mcc", pos.x, pos.z));
            std::fs::read(&path)
                .with_context(|| format!("chunk {pos}: reading {}", path.display()))?
        };
        Ok(Some((compression, payload)))
    }

    /// The location entry at `index` (0 when the header is truncated).
    fn location(&self, index: usize) -> u32 {
        self.bytes.get(index * 4..index * 4 + 4).map_or(0, be_u32)
    }

    fn coord(&self, index: usize) -> ChunkCoord {
        let local = i32::try_from(index).unwrap_or_default();
        ChunkCoord::new(
            self.region.0 * 32 + (local & 31),
            self.region.1 * 32 + (local >> 5),
        )
    }
}

fn be_u32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn compression_of(id: u8) -> Result<Compression> {
    match Compression::from_id(id) {
        Some(compression) => Ok(compression),
        None if id == CUSTOM_COMPRESSION => bail!("custom compression (127) is unsupported"),
        None => bail!("unknown compression id {id}"),
    }
}

/// `r.<x>.<z>.mca` → `(x, z)`.
fn parse_region_name(name: &str) -> Option<(i32, i32)> {
    let mut parts = name.strip_prefix("r.")?.strip_suffix(".mca")?.split('.');
    let x = parts.next()?.parse().ok()?;
    let z = parts.next()?.parse().ok()?;
    parts.next().is_none().then_some((x, z))
}

/// Decompresses a chunk payload.
pub fn decompress(compression: Compression, data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let limit = MAX_CHUNK_BYTES + 1;
    match compression {
        Compression::Gzip => {
            MultiGzDecoder::new(data)
                .take(limit)
                .read_to_end(&mut out)
                .context("gzip")?;
        }
        Compression::Zlib => {
            ZlibDecoder::new(data)
                .take(limit)
                .read_to_end(&mut out)
                .context("zlib")?;
        }
        Compression::None => out.extend_from_slice(data),
        Compression::Lz4 => out = lz4_block_decompress(data)?,
    }
    ensure!(
        u64::try_from(out.len()).unwrap_or(u64::MAX) <= MAX_CHUNK_BYTES,
        "decompressed chunk larger than {MAX_CHUNK_BYTES} bytes"
    );
    Ok(out)
}

/// The region directory of a dimension: `<world>/dimensions/<ns>/<path>/region` (26.3), or
/// the legacy `<world>/region` for the overworld when that is what exists (also `DIM-1` /
/// `DIM1` for the vanilla nether and end).
pub fn region_dir(world_dir: &Path, dimension: &str) -> PathBuf {
    let (namespace, path) = dimension
        .split_once(':')
        .unwrap_or(("minecraft", dimension));
    let modern = world_dir
        .join("dimensions")
        .join(namespace)
        .join(path)
        .join("region");
    if modern.is_dir() {
        return modern;
    }
    let legacy = match dimension {
        OVERWORLD => Some(world_dir.join("region")),
        "minecraft:the_nether" => Some(world_dir.join("DIM-1").join("region")),
        "minecraft:the_end" => Some(world_dir.join("DIM1").join("region")),
        _ => None,
    };
    legacy.filter(|dir| dir.is_dir()).unwrap_or(modern)
}

/// The `r.<x>.<z>.mca` files of `dir` with their region coordinates, sorted by region.
pub fn region_files(dir: &Path) -> Result<Vec<((i32, i32), PathBuf)>> {
    let entries = std::fs::read_dir(dir)
        .with_context(|| format!("listing region directory {}", dir.display()))?;
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.with_context(|| format!("listing {}", dir.display()))?;
        let path = entry.path();
        let region = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(parse_region_name);
        if let Some(region) = region
            && path.is_file()
        {
            files.push((region, path));
        }
    }
    files.sort();
    Ok(files)
}

/// Calls `f` for every chunk of every `r.*.mca` in `dir`, in region then index order. A
/// chunk that fails to decode is passed as `Err` (the walk continues).
pub fn for_each_chunk(
    dir: &Path,
    f: &mut dyn FnMut(ChunkCoord, Result<Compound>) -> Result<()>,
) -> Result<()> {
    for (_, path) in region_files(dir)? {
        let region = RegionFile::open(&path)?;
        for pos in region.chunks() {
            let chunk = region
                .read_chunk(pos)
                .and_then(|c| c.with_context(|| format!("chunk {pos}: absent after listing")));
            f(pos, chunk)?;
        }
    }
    Ok(())
}

/// The `Status` of every chunk stored in `dir` (unreadable chunks are omitted; a missing
/// directory has no chunks yet). Statuses are full identifiers (`minecraft:full`). Used by
/// WP-A to poll forceload pregeneration.
pub fn scan_statuses(dir: &Path) -> Result<BTreeMap<ChunkCoord, String>> {
    let mut statuses = BTreeMap::new();
    if !dir.exists() {
        return Ok(statuses);
    }
    for_each_chunk(dir, &mut |pos, chunk| {
        if let Some(status) = chunk
            .ok()
            .as_ref()
            .and_then(|c| c.get("Status").or_else(|| c.get("status")))
            .and_then(plank_nbt::Tag::as_str)
        {
            statuses.insert(pos, full_identifier(status));
        }
        Ok(())
    })?;
    Ok(statuses)
}

/// Adds the `minecraft:` namespace to a bare identifier (vanilla's identifier parsing).
pub fn full_identifier(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}

#[cfg(test)]
pub(crate) mod testing {
    //! Builders for synthetic region files (shared with `disk.rs` tests).

    use std::io::Write;

    use flate2::Compression as Level;
    use flate2::write::{GzEncoder, ZlibEncoder};
    use plank_nbt::Compound;

    use super::{Compression, SECTOR_BYTES, lz4};
    use crate::model::ChunkCoord;

    /// The compressed payload of `nbt`.
    pub(crate) fn compress(nbt: &Compound, compression: Compression) -> Vec<u8> {
        let raw = plank_nbt::to_file_bytes("", nbt).unwrap();
        match compression {
            Compression::Gzip => {
                let mut e = GzEncoder::new(Vec::new(), Level::default());
                e.write_all(&raw).unwrap();
                e.finish().unwrap()
            }
            Compression::Zlib => {
                let mut e = ZlibEncoder::new(Vec::new(), Level::default());
                e.write_all(&raw).unwrap();
                e.finish().unwrap()
            }
            Compression::None => raw,
            Compression::Lz4 => lz4::testing::stream(&raw),
        }
    }

    /// A region file builder: records are appended after the header, sector-aligned.
    pub(crate) struct RegionBuilder {
        header: Vec<u8>,
        body: Vec<u8>,
    }

    impl RegionBuilder {
        pub(crate) fn new() -> Self {
            Self {
                header: vec![0; 2 * SECTOR_BYTES],
                body: Vec::new(),
            }
        }

        /// Appends a record (`length`, `id`, `payload`, then `tail` stale bytes) and points
        /// the location of `pos` at it.
        pub(crate) fn raw(&mut self, pos: ChunkCoord, id: u8, payload: &[u8], tail: &[u8]) {
            let sector = 2 + self.body.len() / SECTOR_BYTES;
            let length = u32::try_from(payload.len() + 1).unwrap();
            let mut record = length.to_be_bytes().to_vec();
            record.push(id);
            record.extend_from_slice(payload);
            record.extend_from_slice(tail);
            let count = record.len().div_ceil(SECTOR_BYTES);
            record.resize(count * SECTOR_BYTES, 0);
            self.body.extend(record);
            self.locate(
                pos,
                u32::try_from(sector).unwrap(),
                u8::try_from(count).unwrap(),
            );
        }

        /// Appends `nbt` compressed with `compression`.
        pub(crate) fn chunk(&mut self, pos: ChunkCoord, nbt: &Compound, compression: Compression) {
            self.raw(pos, compression.id(), &compress(nbt, compression), &[]);
        }

        /// Sets a location entry directly.
        pub(crate) fn locate(&mut self, pos: ChunkCoord, sector: u32, count: u8) {
            let index = pos.region_index() * 4;
            let value = (sector << 8) | u32::from(count);
            self.header[index..index + 4].copy_from_slice(&value.to_be_bytes());
        }

        /// The file bytes.
        pub(crate) fn build(&self) -> Vec<u8> {
            let mut out = self.header.clone();
            out.extend_from_slice(&self.body);
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{RegionBuilder, compress};
    use super::*;

    fn chunk_nbt(pos: ChunkCoord, status: &str) -> Compound {
        Compound::new()
            .with("DataVersion", 5023)
            .with("xPos", pos.x)
            .with("zPos", pos.z)
            .with("Status", status)
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "plank-worldlab-anvil-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn region_names_and_indices() {
        assert_eq!(parse_region_name("r.0.0.mca"), Some((0, 0)));
        assert_eq!(parse_region_name("r.-1.12.mca"), Some((-1, 12)));
        assert_eq!(parse_region_name("r.0.0.mcc"), None);
        assert_eq!(parse_region_name("r.0.mca"), None);
        assert_eq!(parse_region_name("r.0.0.0.mca"), None);
        let region = RegionFile::from_bytes((-1, 2), Vec::new(), None);
        assert_eq!(region.coord(0), ChunkCoord::new(-32, 64));
        assert_eq!(region.coord(33), ChunkCoord::new(-31, 65));
        assert_eq!(ChunkCoord::new(-31, 65).region_index(), 33);
        assert!(region.chunks().is_empty());
    }

    #[test]
    fn reads_every_compression() {
        let mut builder = RegionBuilder::new();
        let kinds = [
            Compression::Gzip,
            Compression::Zlib,
            Compression::None,
            Compression::Lz4,
        ];
        for (x, &compression) in (0..).zip(&kinds) {
            let pos = ChunkCoord::new(x, 0);
            builder.chunk(pos, &chunk_nbt(pos, "minecraft:full"), compression);
        }
        let region = RegionFile::from_bytes((0, 0), builder.build(), None);
        assert_eq!(region.chunks().len(), 4);
        for x in 0..4 {
            let pos = ChunkCoord::new(x, 0);
            let nbt = region.read_chunk(pos).unwrap().unwrap();
            assert_eq!(nbt, chunk_nbt(pos, "minecraft:full"), "compression {x}");
        }
        // Absent chunk.
        assert_eq!(region.read_chunk(ChunkCoord::new(5, 5)).unwrap(), None);
        // Outside the region.
        assert!(region.read_chunk(ChunkCoord::new(32, 0)).is_err());
    }

    #[test]
    fn lz4_payload_with_a_real_lz4_block() {
        // One literal-only LZ4 block (token 0x26) followed by a raw block (0x16).
        let nbt = chunk_nbt(ChunkCoord::new(0, 0), "minecraft:full");
        let raw = plank_nbt::to_file_bytes("", &nbt).unwrap();
        let (a, b) = raw.split_at(raw.len() / 2);
        let mut payload = lz4::testing::block(a, 0x20);
        payload.extend(lz4::testing::block(b, 0x10));
        payload.extend(lz4::testing::end_mark());
        assert_eq!(payload[8], 0x26);
        let mut builder = RegionBuilder::new();
        builder.raw(ChunkCoord::new(0, 0), 4, &payload, &[]);
        let region = RegionFile::from_bytes((0, 0), builder.build(), None);
        assert_eq!(region.read_chunk(ChunkCoord::new(0, 0)).unwrap(), Some(nbt));
    }

    #[test]
    fn ignores_stale_tail_bytes() {
        let pos = ChunkCoord::new(3, 7);
        let mut builder = RegionBuilder::new();
        let payload = compress(&chunk_nbt(pos, "minecraft:full"), Compression::Zlib);
        builder.raw(pos, 2, &payload, &[0xAB; 100]);
        let region = RegionFile::from_bytes((0, 0), builder.build(), None);
        assert_eq!(
            region.read_chunk(pos).unwrap(),
            Some(chunk_nbt(pos, "minecraft:full"))
        );
        // The file may end right after the record (Paper does not pad while running).
        let mut unpadded = RegionBuilder::new();
        unpadded.raw(pos, 2, &payload, &[]);
        let mut bytes = unpadded.build();
        bytes.truncate(2 * SECTOR_BYTES + 5 + payload.len());
        let region = RegionFile::from_bytes((0, 0), bytes, None);
        assert!(region.read_chunk(pos).unwrap().is_some());
    }

    #[test]
    fn reads_external_chunks() {
        let dir = temp_dir("external");
        let pos = ChunkCoord::new(-1, -33);
        let nbt = chunk_nbt(pos, "minecraft:full");
        std::fs::write(dir.join("c.-1.-33.mcc"), compress(&nbt, Compression::Zlib)).unwrap();
        let mut builder = RegionBuilder::new();
        builder.raw(pos, 0x82, &[], &[]);
        std::fs::write(dir.join("r.-1.-2.mca"), builder.build()).unwrap();
        let region = RegionFile::open(&dir.join("r.-1.-2.mca")).unwrap();
        assert_eq!(region.region(), (-1, -2));
        assert_eq!(region.read_chunk(pos).unwrap(), Some(nbt));
        // Without the .mcc file the chunk is unreadable.
        std::fs::remove_file(dir.join("c.-1.-33.mcc")).unwrap();
        assert!(region.read_chunk(pos).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_bad_locations_and_records() {
        let pos = ChunkCoord::new(0, 0);
        let payload = compress(&chunk_nbt(pos, "minecraft:full"), Compression::Zlib);
        let read = |builder: &RegionBuilder| {
            RegionFile::from_bytes((0, 0), builder.build(), None).read_chunk(pos)
        };
        // Sector inside the header.
        let mut b = RegionBuilder::new();
        b.raw(pos, 2, &payload, &[]);
        b.locate(pos, 1, 1);
        assert!(read(&b).is_err());
        // Zero sectors.
        b.locate(pos, 2, 0);
        assert!(read(&b).is_err());
        // Record outside the file.
        b.locate(pos, 40, 1);
        assert!(read(&b).is_err());
        // Length larger than the sectors.
        let mut long = RegionBuilder::new();
        long.raw(pos, 2, &vec![0; SECTOR_BYTES], &[]);
        long.locate(pos, 2, 1);
        assert!(read(&long).is_err());
        // Length 0.
        let mut zero = RegionBuilder::new();
        zero.raw(pos, 2, &payload, &[]);
        let mut bytes = zero.build();
        bytes[2 * SECTOR_BYTES..2 * SECTOR_BYTES + 4].copy_from_slice(&[0; 4]);
        let region = RegionFile::from_bytes((0, 0), bytes, None);
        assert!(region.read_chunk(pos).is_err());
        // Custom and unknown compression.
        for id in [127, 9] {
            let mut b = RegionBuilder::new();
            b.raw(pos, id, &payload, &[]);
            let error = read(&b).unwrap_err();
            assert!(format!("{error:#}").contains("compression"), "{error:#}");
        }
        // Corrupt payload.
        let mut b = RegionBuilder::new();
        b.raw(pos, 2, &payload[..payload.len() / 2], &[]);
        assert!(read(&b).is_err());
        // Truncated header: entries past the end read as absent.
        let region = RegionFile::from_bytes((0, 0), vec![0; 100], None);
        assert!(region.chunks().is_empty());
        assert_eq!(region.read_chunk(ChunkCoord::new(31, 31)).unwrap(), None);
    }

    #[test]
    fn walks_directories_and_scans_statuses() {
        let dir = temp_dir("walk");
        let mut a = RegionBuilder::new();
        a.chunk(
            ChunkCoord::new(0, 0),
            &chunk_nbt(ChunkCoord::new(0, 0), "minecraft:full"),
            Compression::Zlib,
        );
        a.chunk(
            ChunkCoord::new(1, 0),
            &chunk_nbt(ChunkCoord::new(1, 0), "features"),
            Compression::Gzip,
        );
        a.raw(ChunkCoord::new(2, 0), 2, b"not zlib", &[]);
        std::fs::write(dir.join("r.0.0.mca"), a.build()).unwrap();
        let mut b = RegionBuilder::new();
        b.chunk(
            ChunkCoord::new(-1, 0),
            &chunk_nbt(ChunkCoord::new(-1, 0), "minecraft:full"),
            Compression::None,
        );
        std::fs::write(dir.join("r.-1.0.mca"), b.build()).unwrap();
        std::fs::write(dir.join("notes.txt"), b"ignored").unwrap();

        let mut seen = Vec::new();
        for_each_chunk(&dir, &mut |pos, chunk| {
            seen.push((pos, chunk.is_ok()));
            Ok(())
        })
        .unwrap();
        assert_eq!(
            seen,
            [
                (ChunkCoord::new(-1, 0), true),
                (ChunkCoord::new(0, 0), true),
                (ChunkCoord::new(1, 0), true),
                (ChunkCoord::new(2, 0), false),
            ]
        );
        let statuses = scan_statuses(&dir).unwrap();
        assert_eq!(statuses.len(), 3);
        assert_eq!(statuses[&ChunkCoord::new(1, 0)], "minecraft:features");
        assert_eq!(statuses[&ChunkCoord::new(-1, 0)], "minecraft:full");
        assert!(scan_statuses(&dir.join("missing")).unwrap().is_empty());
        assert!(for_each_chunk(&dir.join("missing"), &mut |_, _| Ok(())).is_err());
        // The callback can stop the walk.
        let stopped = for_each_chunk(&dir, &mut |_, _| bail!("stop"));
        assert!(stopped.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn region_dirs() {
        let world = temp_dir("dirs");
        let modern = world.join("dimensions/minecraft/overworld/region");
        // Neither exists: the 26.3 path.
        assert_eq!(region_dir(&world, OVERWORLD), modern);
        std::fs::create_dir_all(world.join("region")).unwrap();
        assert_eq!(region_dir(&world, OVERWORLD), world.join("region"));
        std::fs::create_dir_all(&modern).unwrap();
        assert_eq!(region_dir(&world, OVERWORLD), modern);
        assert_eq!(
            region_dir(&world, "minecraft:the_nether"),
            world.join("dimensions/minecraft/the_nether/region")
        );
        assert_eq!(
            region_dir(&world, "custom:moon"),
            world.join("dimensions/custom/moon/region")
        );
        let _ = std::fs::remove_dir_all(&world);
    }

    #[test]
    fn decompress_and_identifiers() {
        assert_eq!(decompress(Compression::None, b"abc").unwrap(), b"abc");
        assert!(decompress(Compression::Zlib, b"junk").is_err());
        assert!(decompress(Compression::Gzip, b"junk").is_err());
        assert!(decompress(Compression::Lz4, b"junk").is_err());
        assert_eq!(full_identifier("full"), "minecraft:full");
        assert_eq!(full_identifier("custom:x"), "custom:x");
    }
}
