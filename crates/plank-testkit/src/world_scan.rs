//! An independent reader for Anvil worlds, used as the oracle of world tests (M3 design §5, §7.4).
//!
//! It has its **own** region and record parser, so a test never checks `plank-anvil` with
//! `plank-anvil`: compression ids 1 (gzip), 2 (zlib) and 3 (none) are decoded; 4 (`LZ4Block`) and
//! anything else is reported as [`RecordBody::Opaque`]; damaged records are
//! [`RecordBody::Invalid`] instead of errors, so one bad slot never hides the rest of a scan.
//! NBT documents are parsed with `plank-nbt` (the long-stable M1 codec).
//!
//! Besides scanning (`chunk_records`, `full_chunks`, `full_with_full_neighbours`) it snapshots
//! whole directories to prove files were not touched ([`snapshot`], [`assert_untouched`]) and
//! runs the settle procedure that turns a Paper world into the frozen snapshot S ([`settle`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use flate2::read::{MultiGzDecoder, ZlibDecoder};
use plank_nbt::Compound;
use plank_types::ChunkPos;

use crate::paper::ThrowawayPaper;

/// Bytes per region sector.
const SECTOR: usize = 4096;

/// Decompressed records larger than this are reported invalid (vanilla's own cap is far lower
/// for real chunks; this only stops a corrupt length from exhausting memory).
const MAX_DECOMPRESSED: u64 = 1 << 30;

/// What a record holds once decoded.
#[derive(Debug, Clone, PartialEq)]
pub enum RecordBody {
    /// The NBT root compound (compression 1, 2 or 3).
    Nbt(Compound),
    /// A record this reader does not decode (`LZ4Block`, id 4, or an unknown id).
    Opaque {
        /// The compression id (without the external flag).
        compression: u8,
    },
    /// A record that cannot be read: why.
    Invalid(String),
}

/// One chunk record of a region file.
#[derive(Debug, Clone, PartialEq)]
pub struct ChunkRecord {
    /// The chunk position (from the region file name and the slot).
    pub pos: ChunkPos,
    /// The header timestamp (seconds since the epoch).
    pub timestamp: u32,
    /// The first sector and the sector count from the header.
    pub sectors: (u32, u8),
    /// The compression id without the external flag (`0x80`).
    pub compression: u8,
    /// Whether the payload lives in `c.<x>.<z>.mcc`.
    pub external: bool,
    /// The exact record bytes as stored: `[length BE][id][payload]` (for an external record,
    /// the stub). Empty when the header points outside the file.
    pub raw: Vec<u8>,
    /// The decoded body.
    pub body: RecordBody,
}

impl ChunkRecord {
    /// The root compound, if the record decoded.
    pub fn nbt(&self) -> Option<&Compound> {
        match &self.body {
            RecordBody::Nbt(root) => Some(root),
            _ => None,
        }
    }

    /// The root status string: `status` in 26.4, `Status` in 26.3.
    pub fn status(&self) -> Option<&str> {
        let root = self.nbt()?;
        root.get("status").or_else(|| root.get("Status"))?.as_str()
    }

    /// Whether the chunk is FULL (`minecraft:full`; the namespace defaults to `minecraft`).
    pub fn is_full(&self) -> bool {
        matches!(self.status(), Some("minecraft:full" | "full"))
    }

    /// The root `DataVersion`.
    pub fn data_version(&self) -> Option<i64> {
        self.nbt()?.get("DataVersion")?.as_i64()
    }
}

/// Parses a region file name `r.<x>.<z>.mca` into region coordinates.
pub fn region_coords(path: &Path) -> Option<(i32, i32)> {
    let name = path.file_name()?.to_str()?;
    let mut parts = name.split('.');
    if parts.next()? != "r" {
        return None;
    }
    let x = parts.next()?.parse().ok()?;
    let z = parts.next()?.parse().ok()?;
    (parts.next()? == "mca" && parts.next().is_none()).then_some((x, z))
}

/// Reads every record of one region file, in slot order. Only I/O errors and a file name that
/// is not `r.<x>.<z>.mca` fail; damaged records are [`RecordBody::Invalid`]. A header shorter
/// than 8192 bytes counts as zero past its end, as in vanilla.
pub fn read_region(path: &Path) -> Result<Vec<ChunkRecord>> {
    let (rx, rz) = region_coords(path)
        .with_context(|| format!("{} is not named r.<x>.<z>.mca", path.display()))?;
    let data = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut records = Vec::new();
    for slot in 0..1024usize {
        let entry = be_u32(&data, slot * 4);
        if entry == 0 {
            continue;
        }
        let timestamp = be_u32(&data, SECTOR + slot * 4);
        let pos = ChunkPos::new(
            rx * 32 + i32::try_from(slot % 32).unwrap_or(0),
            rz * 32 + i32::try_from(slot / 32).unwrap_or(0),
        );
        records.push(parse_record(&data, dir, pos, entry, timestamp));
    }
    Ok(records)
}

/// Decodes the record that header entry `entry` points at.
fn parse_record(data: &[u8], dir: &Path, pos: ChunkPos, entry: u32, timestamp: u32) -> ChunkRecord {
    let sector = entry >> 8;
    let count = u8::try_from(entry & 0xFF).unwrap_or(u8::MAX);
    let mut record = ChunkRecord {
        pos,
        timestamp,
        sectors: (sector, count),
        compression: 0,
        external: false,
        raw: Vec::new(),
        body: RecordBody::Invalid(String::new()),
    };
    let start = sector as usize * SECTOR;
    if sector < 2 || start + 5 > data.len() {
        record.body = RecordBody::Invalid(format!(
            "header points at sector {sector}, outside the file"
        ));
        return record;
    }
    let length = be_u32(data, start) as usize;
    let Some(end) = (start + 4)
        .checked_add(length)
        .filter(|&end| length > 0 && end <= data.len())
    else {
        record.body = RecordBody::Invalid(format!("record length {length} does not fit the file"));
        return record;
    };
    record.raw = data[start..end].to_vec();
    let id = data[start + 4];
    record.compression = id & 0x7F;
    record.external = id & 0x80 != 0;
    let external;
    let payload: &[u8] = if record.external {
        let mcc = dir.join(format!("c.{}.{}.mcc", pos.x, pos.z));
        match fs::read(&mcc) {
            Ok(bytes) => {
                external = bytes;
                &external
            }
            Err(e) => {
                record.body = RecordBody::Invalid(format!("{}: {e}", mcc.display()));
                return record;
            }
        }
    } else {
        &data[start + 5..end]
    };
    record.body = decode_payload(record.compression, payload);
    record
}

/// Decompresses and parses a record payload with compression id `compression`.
pub fn decode_payload(compression: u8, payload: &[u8]) -> RecordBody {
    let bytes = match compression {
        1 => inflate(MultiGzDecoder::new(payload)),
        2 => inflate(ZlibDecoder::new(payload)),
        3 => Ok(payload.to_vec()),
        _ => return RecordBody::Opaque { compression },
    };
    match bytes {
        Ok(bytes) => match plank_nbt::from_file_bytes(&bytes) {
            Ok((_, root)) => RecordBody::Nbt(root),
            Err(e) => RecordBody::Invalid(format!("NBT: {e}")),
        },
        Err(e) => RecordBody::Invalid(format!("decompression: {e}")),
    }
}

/// Decodes a standalone record (`[length BE][id][payload]`, the format of the
/// `tests/fixtures/26.3/chunks/*` fixtures). External records are invalid here.
pub fn decode_record(raw: &[u8]) -> RecordBody {
    if raw.len() < 5 {
        return RecordBody::Invalid(format!("{} bytes is too short for a record", raw.len()));
    }
    let length = be_u32(raw, 0) as usize;
    if length == 0 || length + 4 > raw.len() {
        return RecordBody::Invalid(format!(
            "record length {length} does not fit {} bytes",
            raw.len()
        ));
    }
    let id = raw[4];
    if id & 0x80 != 0 {
        return RecordBody::Invalid("external record without its .mcc file".to_owned());
    }
    decode_payload(id, &raw[5..4 + length])
}

fn inflate(reader: impl std::io::Read) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    reader.take(MAX_DECOMPRESSED + 1).read_to_end(&mut out)?;
    if out.len() as u64 > MAX_DECOMPRESSED {
        return Err(std::io::Error::other("more than 1 GiB decompressed"));
    }
    Ok(out)
}

fn be_u32(data: &[u8], at: usize) -> u32 {
    data.get(at..at + 4)
        .and_then(|b| b.try_into().ok())
        .map_or(0, u32::from_be_bytes)
}

/// Every record of every `r.<x>.<z>.mca` in `region_dir`, by chunk position. A missing directory
/// is an empty world.
pub fn chunk_records(region_dir: &Path) -> Result<BTreeMap<ChunkPos, ChunkRecord>> {
    let mut records = BTreeMap::new();
    if !region_dir.exists() {
        return Ok(records);
    }
    let mut files: Vec<PathBuf> = fs::read_dir(region_dir)
        .with_context(|| format!("listing {}", region_dir.display()))?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| region_coords(path).is_some())
        .collect();
    files.sort();
    for file in files {
        for record in read_region(&file)? {
            records.insert(record.pos, record);
        }
    }
    Ok(records)
}

/// The FULL chunks of `region_dir`.
pub fn full_chunks(region_dir: &Path) -> Result<BTreeSet<ChunkPos>> {
    Ok(full_set(&chunk_records(region_dir)?))
}

/// The FULL chunks whose eight neighbours are FULL too: the chunks whose light and packets a
/// server cannot change by generating around them, so cross-server comparisons use them.
pub fn full_with_full_neighbours(region_dir: &Path) -> Result<BTreeSet<ChunkPos>> {
    Ok(with_full_neighbours(&full_chunks(region_dir)?))
}

/// The FULL positions of a scan.
pub fn full_set(records: &BTreeMap<ChunkPos, ChunkRecord>) -> BTreeSet<ChunkPos> {
    records
        .values()
        .filter(|record| record.is_full())
        .map(|record| record.pos)
        .collect()
}

/// The members of `full` whose eight neighbours are members too.
pub fn with_full_neighbours(full: &BTreeSet<ChunkPos>) -> BTreeSet<ChunkPos> {
    full.iter()
        .copied()
        .filter(|pos| {
            (-1..=1)
                .all(|dx| (-1..=1).all(|dz| full.contains(&ChunkPos::new(pos.x + dx, pos.z + dz))))
        })
        .collect()
}

/// Every file under `dir` (recursively) with its bytes, keyed by its path relative to `dir`.
/// A missing directory gives an empty snapshot.
pub fn snapshot(dir: &Path) -> Result<BTreeMap<PathBuf, Vec<u8>>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) -> Result<()> {
        for entry in fs::read_dir(dir).with_context(|| format!("listing {}", dir.display()))? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                walk(base, &path, out)?;
            } else {
                let bytes =
                    fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
                out.insert(
                    path.strip_prefix(base).unwrap_or(&path).to_path_buf(),
                    bytes,
                );
            }
        }
        Ok(())
    }
    let mut out = BTreeMap::new();
    if dir.exists() {
        walk(dir, dir, &mut out)?;
    }
    Ok(out)
}

/// Fails unless every file matching one of `globs` is identical in `before` and `after`
/// (same bytes, neither added nor removed). Globs use `/` separators: `*` and `?` match within
/// one path segment, `**` matches any number of segments (`dimensions/minecraft/the_nether/**`).
pub fn assert_untouched(
    before: &BTreeMap<PathBuf, Vec<u8>>,
    after: &BTreeMap<PathBuf, Vec<u8>>,
    globs: &[&str],
) -> Result<()> {
    let paths: BTreeSet<&PathBuf> = before.keys().chain(after.keys()).collect();
    let mut problems = Vec::new();
    for path in paths {
        let text = slash_path(path);
        if !globs.iter().any(|glob| glob_matches(glob, &text)) {
            continue;
        }
        match (before.get(path), after.get(path)) {
            (Some(_), None) => problems.push(format!("removed: {text}")),
            (None, Some(_)) => problems.push(format!("added: {text}")),
            (Some(a), Some(b)) if a != b => {
                problems.push(format!(
                    "changed: {text} ({} -> {} bytes)",
                    a.len(),
                    b.len()
                ));
            }
            _ => {}
        }
    }
    if !problems.is_empty() {
        bail!(
            "{} file(s) under {globs:?} were touched:\n  {}",
            problems.len(),
            problems.join("\n  ")
        );
    }
    Ok(())
}

/// A relative path with `/` separators.
fn slash_path(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Matches a `/`-separated path against a glob (see [`assert_untouched`]).
pub fn glob_matches(glob: &str, path: &str) -> bool {
    let pattern: Vec<&str> = glob.split('/').filter(|s| !s.is_empty()).collect();
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match_segments(&pattern, &segments)
}

fn match_segments(pattern: &[&str], path: &[&str]) -> bool {
    match pattern.split_first() {
        None => path.is_empty(),
        Some((&"**", rest)) => (0..=path.len()).any(|skip| match_segments(rest, &path[skip..])),
        Some((first, rest)) => path.split_first().is_some_and(|(segment, tail)| {
            match_segment(first, segment) && match_segments(rest, tail)
        }),
    }
}

fn match_segment(pattern: &str, text: &str) -> bool {
    fn go(p: &[char], t: &[char]) -> bool {
        match p.split_first() {
            None => t.is_empty(),
            Some(('*', rest)) => (0..=t.len()).any(|skip| go(rest, &t[skip..])),
            Some(('?', rest)) => t.split_first().is_some_and(|(_, tail)| go(rest, tail)),
            Some((c, rest)) => t
                .split_first()
                .is_some_and(|(d, tail)| c == d && go(rest, tail)),
        }
    }
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    go(&p, &t)
}

/// Writes a region file holding `records` (`(pos, timestamp, record bytes)`, each
/// `[length BE][id][payload]`), laid out from sector 2 in the given order and padded to whole
/// sectors. An independent writer for building test worlds; every position must belong to the
/// region named by `path`.
pub fn write_region(path: &Path, records: &[(ChunkPos, u32, &[u8])]) -> Result<()> {
    let (rx, rz) = region_coords(path)
        .with_context(|| format!("{} is not named r.<x>.<z>.mca", path.display()))?;
    let mut header = vec![0u8; 2 * SECTOR];
    let mut body = Vec::new();
    let mut next_sector = 2usize;
    for (pos, timestamp, raw) in records {
        if pos.x.div_euclid(32) != rx || pos.z.div_euclid(32) != rz {
            bail!("chunk {pos:?} is not in region {rx}, {rz}");
        }
        let sectors = raw.len().div_ceil(SECTOR).max(1);
        let entry =
            u32::try_from((next_sector << 8) | sectors.min(255)).context("region too large")?;
        let slot = usize::try_from(pos.x.rem_euclid(32) + pos.z.rem_euclid(32) * 32)?;
        header[slot * 4..slot * 4 + 4].copy_from_slice(&entry.to_be_bytes());
        header[SECTOR + slot * 4..SECTOR + slot * 4 + 4].copy_from_slice(&timestamp.to_be_bytes());
        body.extend_from_slice(raw);
        body.resize(body.len().next_multiple_of(SECTOR), 0);
        next_sector += sectors;
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    header.extend_from_slice(&body);
    fs::write(path, header).with_context(|| format!("writing {}", path.display()))
}

/// Parameters of [`settle`]. The defaults are the M3 design's procedure for snapshot S.
#[derive(Debug, Clone)]
pub struct SettleOptions {
    /// The block rectangle passed to `forceload add` (`x1 z1 x2 z2`; at most 256 chunks).
    pub forceload: [i32; 4],
    /// The chunk square that must be FULL, as inclusive corners.
    pub full_area: (ChunkPos, ChunkPos),
    /// A scan counts as settled when it equals a scan taken at least this long before.
    pub stable_for: Duration,
    /// Pause between scans.
    pub poll: Duration,
    /// The whole procedure fails after this long.
    pub timeout: Duration,
    /// The overworld region directory inside the container.
    pub region_path: String,
}

impl Default for SettleOptions {
    fn default() -> Self {
        Self {
            // Chunks [-8, 7]²; ticket level 31 at the border makes a ring of two more FULL
            // chunks, so [-10, 9]² ends up FULL.
            forceload: [-128, -128, 127, 127],
            full_area: (ChunkPos::new(-10, -10), ChunkPos::new(9, 9)),
            stable_for: Duration::from_secs(10),
            poll: Duration::from_secs(5),
            timeout: Duration::from_mins(10),
            region_path: "/data/world/dimensions/minecraft/overworld/region".to_owned(),
        }
    }
}

/// What [`settle`] observed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettleReport {
    /// Scans taken.
    pub scans: usize,
    /// Records in the final scan.
    pub records: usize,
    /// FULL chunks in the final scan.
    pub full: usize,
    /// Time from the first `forceload` to the settled scan.
    pub elapsed: Duration,
}

/// The settle procedure (M3 design §7.4): sets the deterministic game rules
/// (`random_tick_speed 0`, `mob_griefing false`, persisted in `game_rules.dat`), freezes ticks,
/// force-loads `options.forceload`, then repeats { `save-all flush`; copy the region directory
/// out; scan } until every chunk of `options.full_area` is FULL and every record equals a scan
/// taken at least `options.stable_for` earlier; finally `forceload remove all`. The caller then
/// stops the server with [`ThrowawayPaper::stop_and_copy_world`].
pub fn settle(paper: &mut ThrowawayPaper, options: &SettleOptions) -> Result<SettleReport> {
    for rule in [
        "gamerule random_tick_speed 0",
        "gamerule mob_griefing false",
    ] {
        let out = paper.rcon(rule)?;
        if !out.to_ascii_lowercase().contains("set to") && !out.contains("is now") {
            bail!("`{rule}` answered {out:?}");
        }
    }
    paper.freeze()?;
    let [x1, z1, x2, z2] = options.forceload;
    paper.rcon(&format!("forceload add {x1} {z1} {x2} {z2}"))?;
    let started = Instant::now();
    let mut baseline: Option<(Instant, BTreeMap<ChunkPos, Vec<u8>>)> = None;
    let mut scans = 0;
    loop {
        paper.save_all()?;
        let tmp = tempfile::tempdir()?;
        let copy = tmp.path().join("region");
        paper.copy_out(&options.region_path, &copy)?;
        let records = chunk_records(&copy)?;
        scans += 1;
        let full = full_set(&records);
        let (lo, hi) = options.full_area;
        let missing = (lo.x..=hi.x)
            .flat_map(|x| (lo.z..=hi.z).map(move |z| ChunkPos::new(x, z)))
            .filter(|pos| !full.contains(pos))
            .count();
        let current: BTreeMap<ChunkPos, Vec<u8>> = records
            .iter()
            .map(|(pos, r)| (*pos, r.raw.clone()))
            .collect();
        if missing == 0 {
            match &baseline {
                Some((at, previous)) if *previous == current => {
                    if at.elapsed() >= options.stable_for {
                        paper.rcon("forceload remove all")?;
                        return Ok(SettleReport {
                            scans,
                            records: records.len(),
                            full: full.len(),
                            elapsed: started.elapsed(),
                        });
                    }
                }
                _ => baseline = Some((Instant::now(), current)),
            }
        } else {
            baseline = None;
        }
        if started.elapsed() > options.timeout {
            bail!(
                "the world did not settle within {} s: {missing} chunk(s) of the FULL area are \
                 not FULL yet ({} FULL of {} records after {scans} scans); if `tick freeze` \
                 stalls generation, unfreeze and rely on the game rules",
                options.timeout.as_secs(),
                full.len(),
                records.len()
            );
        }
        std::thread::sleep(options.poll);
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use flate2::Compression;
    use flate2::write::{GzEncoder, ZlibEncoder};

    use super::*;
    use crate::fixtures;

    fn nbt_bytes(status: &str, x: i32, z: i32) -> Vec<u8> {
        let root = Compound::new()
            .with("DataVersion", 5023i32)
            .with("xPos", x)
            .with("zPos", z)
            .with("Status", status);
        plank_nbt::to_file_bytes("", &root).unwrap()
    }

    fn record(id: u8, payload: &[u8]) -> Vec<u8> {
        let mut raw = u32::try_from(payload.len() + 1)
            .unwrap()
            .to_be_bytes()
            .to_vec();
        raw.push(id);
        raw.extend_from_slice(payload);
        raw
    }

    fn zlib(bytes: &[u8]) -> Vec<u8> {
        let mut e = ZlibEncoder::new(Vec::new(), Compression::default());
        e.write_all(bytes).unwrap();
        e.finish().unwrap()
    }

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut e = GzEncoder::new(Vec::new(), Compression::default());
        e.write_all(bytes).unwrap();
        e.finish().unwrap()
    }

    #[test]
    fn region_names() {
        assert_eq!(region_coords(Path::new("r.0.-1.mca")), Some((0, -1)));
        assert_eq!(region_coords(Path::new("x/r.-3.12.mca")), Some((-3, 12)));
        assert_eq!(region_coords(Path::new("r.0.0.mcc")), None);
        assert_eq!(region_coords(Path::new("c.0.0.mcc")), None);
        assert_eq!(region_coords(Path::new("r.a.0.mca")), None);
    }

    #[test]
    fn flat_world_fixture_scans() {
        // Fixtures are scanned on a copy (tests never open fixtures in place).
        let world = fixtures::copy_to_temp("worlds/flat").unwrap();
        let region = world.path().join("dimensions/minecraft/overworld/region");
        let records = chunk_records(&region).unwrap();
        let full = full_set(&records);
        for pos in [(0, 0), (1, 0), (0, 1), (0, -2)] {
            assert!(
                full.contains(&ChunkPos::new(pos.0, pos.1)),
                "{pos:?} is FULL"
            );
        }
        let protos: Vec<_> = records.values().filter(|r| !r.is_full()).collect();
        assert!(!protos.is_empty(), "the flat world keeps proto chunks");
        assert!(records.values().all(|r| r.data_version() == Some(5023)));
        assert!(records.values().all(|r| r.compression == 2 && !r.external));
        // Three FULL chunks in a row of the region are not enough for a FULL neighbourhood.
        assert!(with_full_neighbours(&full).is_empty());
        assert_eq!(full_chunks(&region).unwrap(), full);
        let before = snapshot(world.path()).unwrap();
        assert_eq!(snapshot(world.path()).unwrap(), before);
    }

    #[test]
    fn repacked_regions_hold_the_record_fixtures_verbatim() {
        let world = fixtures::copy_to_temp("worlds/flat").unwrap();
        let region = world.path().join("dimensions/minecraft/overworld/region");
        let records = chunk_records(&region).unwrap();
        for (fixture, pos) in [
            ("chunks/flat.full.0.0", ChunkPos::new(0, 0)),
            ("chunks/flat.full.0.-2", ChunkPos::new(0, -2)),
            ("chunks/flat.initialize_light.13.0", ChunkPos::new(13, 0)),
            ("chunks/flat.biomes.15.0", ChunkPos::new(15, 0)),
            ("chunks/flat.structure_starts.16.0", ChunkPos::new(16, 0)),
        ] {
            assert_eq!(
                records[&pos].raw,
                fixtures::read(fixture).unwrap(),
                "{fixture}"
            );
        }
        for file in ["r.0.0.mca", "r.0.-1.mca"] {
            let len = fs::metadata(region.join(file)).unwrap().len();
            assert_eq!(
                len % SECTOR as u64,
                0,
                "{file} is padded like a closed region"
            );
        }
        let entities =
            chunk_records(&world.path().join("dimensions/minecraft/overworld/entities")).unwrap();
        assert_eq!(
            entities.keys().copied().collect::<Vec<_>>(),
            [ChunkPos::new(0, 0)]
        );
    }

    #[test]
    fn entities_region_fixture_keeps_its_cleared_slot_out_of_the_scan() {
        let copy = fixtures::copy_to_temp("region/entities.r.0.0.mca").unwrap();
        // The scan needs the region name, so give the copy one.
        let named = copy.dir().join("r.0.0.mca");
        fs::rename(copy.path(), &named).unwrap();
        let bytes = fs::read(&named).unwrap();
        assert_ne!(bytes.len() % SECTOR, 0, "the fixture is unpadded");
        let records = read_region(&named).unwrap();
        assert!(!records.is_empty());
        for record in &records {
            let root = record.nbt().expect("entity chunks decode");
            assert!(root.get("Entities").is_some(), "{:?}", record.pos);
        }
        // A cleared slot (offset 0, timestamp kept) is absent from the scan.
        let cleared = (0..1024usize)
            .filter(|slot| be_u32(&bytes, slot * 4) == 0 && be_u32(&bytes, SECTOR + slot * 4) != 0)
            .count();
        assert!(cleared >= 1, "the fixture has a cleared slot");
        assert_eq!(
            fs::read(&named).unwrap(),
            bytes,
            "scanning never modifies a file"
        );
    }

    #[test]
    fn record_fixtures_decode_and_lz4_is_opaque() {
        for path in fixtures::list("chunks/", "").unwrap() {
            let raw = fixtures::read(&path).unwrap();
            match decode_record(&raw) {
                RecordBody::Nbt(root) => {
                    let (x, z) = fixtures::record_chunk(&path).unwrap();
                    let get = |k: &str| root.get(k).and_then(plank_nbt::Tag::as_i64);
                    assert_eq!(get("xPos"), Some(i64::from(x)), "{path}");
                    assert_eq!(get("zPos"), Some(i64::from(z)), "{path}");
                    assert_eq!(get("DataVersion"), Some(5023), "{path}");
                }
                RecordBody::Opaque { compression } => {
                    assert_eq!(compression, 4, "{path}");
                    assert!(path.contains("lz4"), "{path}");
                }
                RecordBody::Invalid(why) => panic!("{path}: {why}"),
            }
        }
    }

    #[test]
    fn full_status_follows_the_record() {
        let full = fixtures::read("chunks/flat.full.0.0").unwrap();
        let RecordBody::Nbt(root) = decode_record(&full) else {
            panic!("decodes");
        };
        assert_eq!(
            root.get("Status").and_then(plank_nbt::Tag::as_str),
            Some("minecraft:full")
        );
        let proto = fixtures::list("chunks/flat.", "").unwrap();
        assert!(proto.iter().any(|p| !p.contains(".full.")), "{proto:?}");
    }

    #[test]
    fn written_regions_scan_back_with_every_compression() {
        let dir = tempfile::tempdir().unwrap();
        let region = dir.path().join("region");
        let path = region.join("r.-1.0.mca");
        let zlib_full = record(2, &zlib(&nbt_bytes("minecraft:full", -1, 0)));
        let gzip_full = record(1, &gzip(&nbt_bytes("full", -2, 0)));
        let raw_terrain = record(3, &nbt_bytes("minecraft:terrain", -1, 1));
        let lz4 = record(4, b"LZ4Block-opaque");
        let broken = record(2, b"not zlib");
        write_region(
            &path,
            &[
                (ChunkPos::new(-1, 0), 7, &zlib_full),
                (ChunkPos::new(-2, 0), 8, &gzip_full),
                (ChunkPos::new(-1, 1), 9, &raw_terrain),
                (ChunkPos::new(-3, 0), 10, &lz4),
                (ChunkPos::new(-4, 0), 11, &broken),
            ],
        )
        .unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len() % SECTOR as u64, 0);
        let records = chunk_records(&region).unwrap();
        assert_eq!(records.len(), 5);
        let at = |x, z| &records[&ChunkPos::new(x, z)];
        assert!(at(-1, 0).is_full() && at(-2, 0).is_full());
        assert_eq!(at(-1, 0).raw, zlib_full);
        assert_eq!(at(-1, 0).timestamp, 7);
        assert_eq!(at(-1, 1).status(), Some("minecraft:terrain"));
        assert_eq!(at(-3, 0).body, RecordBody::Opaque { compression: 4 });
        assert!(matches!(at(-4, 0).body, RecordBody::Invalid(_)));
        assert_eq!(
            full_set(&records),
            BTreeSet::from([ChunkPos::new(-1, 0), ChunkPos::new(-2, 0)])
        );
        assert!(
            write_region(
                &region.join("r.0.0.mca"),
                &[(ChunkPos::new(-1, 0), 0, &zlib_full)]
            )
            .is_err()
        );
    }

    #[test]
    fn external_records_read_their_mcc_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("r.0.0.mca");
        let stub = [0, 0, 0, 1, 0x82];
        write_region(&path, &[(ChunkPos::new(3, 4), 1, &stub)]).unwrap();
        let missing = read_region(&path).unwrap();
        assert!(missing[0].external);
        assert!(matches!(missing[0].body, RecordBody::Invalid(_)));
        fs::write(
            dir.path().join("c.3.4.mcc"),
            zlib(&nbt_bytes("minecraft:full", 3, 4)),
        )
        .unwrap();
        let found = read_region(&path).unwrap();
        assert!(found[0].is_full());
        assert_eq!(found[0].raw, stub);
        assert!(matches!(decode_record(&stub), RecordBody::Invalid(_)));
    }

    #[test]
    fn damaged_headers_and_lengths_are_invalid_records() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("r.0.0.mca");
        let mut data = vec![0u8; 3 * SECTOR];
        // Slot 0 points at sector 1 (inside the header), slot 1 beyond the end of the file.
        data[0..4].copy_from_slice(&((1u32 << 8) | 1).to_be_bytes());
        data[4..8].copy_from_slice(&((9u32 << 8) | 1).to_be_bytes());
        // Slot 2: sector 2 holds a length larger than the file.
        data[8..12].copy_from_slice(&((2u32 << 8) | 1).to_be_bytes());
        data[2 * SECTOR..2 * SECTOR + 4].copy_from_slice(&100_000u32.to_be_bytes());
        fs::write(&path, &data).unwrap();
        let records = read_region(&path).unwrap();
        assert_eq!(records.len(), 3);
        assert!(
            records
                .iter()
                .all(|r| matches!(r.body, RecordBody::Invalid(_)))
        );
        assert!(records.iter().all(|r| !r.is_full()));
        // A truncated header counts as zero past its end.
        fs::write(&path, &data[..100]).unwrap();
        assert_eq!(read_region(&path).unwrap().len(), 3);
        fs::write(&path, &data[..6]).unwrap();
        assert_eq!(read_region(&path).unwrap().len(), 1);
        assert!(matches!(decode_record(&[0, 0, 0]), RecordBody::Invalid(_)));
        assert!(
            chunk_records(&dir.path().join("missing"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn full_neighbourhoods() {
        let full: BTreeSet<ChunkPos> = (-1..=2)
            .flat_map(|x| (-1..=1).map(move |z| ChunkPos::new(x, z)))
            .collect();
        assert_eq!(
            with_full_neighbours(&full),
            BTreeSet::from([ChunkPos::new(0, 0), ChunkPos::new(1, 0)])
        );
    }

    #[test]
    fn globs() {
        assert!(glob_matches(
            "dimensions/minecraft/the_nether/**",
            "dimensions/minecraft/the_nether/region/r.0.0.mca"
        ));
        assert!(glob_matches(
            "dimensions/minecraft/the_nether/**",
            "dimensions/minecraft/the_nether"
        ));
        assert!(!glob_matches(
            "dimensions/minecraft/the_nether/**",
            "dimensions/minecraft/overworld/x"
        ));
        assert!(glob_matches("players/*/*.json", "players/stats/abc.json"));
        assert!(!glob_matches("players/*/*.json", "players/stats/abc.dat"));
        assert!(glob_matches("**/r.?.?.mca", "a/b/r.0.1.mca"));
        assert!(!glob_matches("**/r.?.?.mca", "a/b/r.0.-1.mca"));
        assert!(glob_matches("level.dat", "level.dat"));
        assert!(!glob_matches("level.dat", "level.dat_old"));
        assert!(glob_matches("**", "anything/at/all"));
    }

    #[test]
    fn untouched_detects_changes_additions_and_removals() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("dimensions/minecraft/the_end/region")).unwrap();
        fs::create_dir_all(root.join("players/stats")).unwrap();
        fs::write(
            root.join("dimensions/minecraft/the_end/region/r.0.0.mca"),
            b"end",
        )
        .unwrap();
        fs::write(root.join("players/stats/a.json"), b"{}").unwrap();
        fs::write(root.join("level.dat"), b"one").unwrap();
        let before = snapshot(root).unwrap();
        assert_eq!(before.len(), 3);

        fs::write(root.join("level.dat"), b"two").unwrap();
        let after = snapshot(root).unwrap();
        let globs = ["dimensions/minecraft/the_end/**", "players/stats/**"];
        assert_untouched(&before, &after, &globs).unwrap();
        assert!(assert_untouched(&before, &after, &["level.dat"]).is_err());

        fs::write(root.join("players/stats/b.json"), b"{}").unwrap();
        let added = snapshot(root).unwrap();
        let err = assert_untouched(&before, &added, &globs)
            .unwrap_err()
            .to_string();
        assert!(err.contains("added: players/stats/b.json"), "{err}");

        fs::remove_file(root.join("dimensions/minecraft/the_end/region/r.0.0.mca")).unwrap();
        let removed = snapshot(root).unwrap();
        let err = assert_untouched(&before, &removed, &globs)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("removed: dimensions/minecraft/the_end/region/r.0.0.mca"),
            "{err}"
        );
        assert!(snapshot(&root.join("missing")).unwrap().is_empty());
    }

    #[test]
    fn settle_defaults_follow_the_design() {
        let options = SettleOptions::default();
        let [x1, z1, x2, z2] = options.forceload;
        let chunks = ((x2 >> 4) - (x1 >> 4) + 1) * ((z2 >> 4) - (z1 >> 4) + 1);
        assert_eq!(
            chunks, 256,
            "forceload accepts at most 256 chunks per command"
        );
        assert_eq!(
            options.full_area,
            (ChunkPos::new(-10, -10), ChunkPos::new(9, 9))
        );
        assert_eq!(options.stable_for, Duration::from_secs(10));
        assert_eq!(options.timeout, Duration::from_mins(10));
    }
}
