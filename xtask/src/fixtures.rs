//! `cargo xtask fixtures extract|repack|verify`: the golden fixtures in `tests/fixtures/26.3/`
//! (M3 design §7.2).
//!
//! Making fixtures is a one-off: `crates/plank-testkit/tests/fixture_pull.rs` stages raw inputs
//! (copies of Paper worlds, LZ4 vectors, probe captures) in `target/fixture-staging/`, the chunks
//! are chosen by hand in `SELECTION.json` (exact coordinates and a reason each), and
//!
//! * `extract` cuts chunk records, copies files and builds the derived files;
//! * `repack` builds small region files from chosen chunks;
//! * both rewrite `MANIFEST.json` (size, SHA-256, kind and source of every fixture);
//! * `verify` (CI policy job) checks every manifest entry, rejects unlisted files, requires the
//!   README to mention every fixture and keeps the folder within its size budget.
//!
//! Region files and records are parsed here with a reader of their own, so fixtures never depend
//! on the code they test.

use std::collections::BTreeSet;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use flate2::read::{MultiGzDecoder, ZlibDecoder};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::util::workspace_root;

/// The fixture folder, relative to the workspace root.
const FIXTURE_DIR: &str = "tests/fixtures/26.3";

/// The whole fixture folder must stay within this many bytes: 450 KiB (M3 design §7.2), raised
/// by 64 KiB in M9 (W0-X) for `m9/` — the JDK hash-order cases the redstone wire and piston
/// orders are tested against, plus the debug and tick packet bodies — when the folder was
/// already within 2 KiB of the old budget, and by 64 KiB in M9b (W0-A) for `m9b/` — the climate
/// cases (38 KiB) the environment port is tested against, plus the M9b spikes' packet bodies —
/// when 24 KiB were left, and by 64 KiB in M10b (W0) for `m10b/` — the projectile trajectories
/// (20 KiB) the movement families are replayed against, plus the spikes' packet bodies — when
/// half a KiB was left.
pub const SIZE_BUDGET: u64 = (450 + 64 + 64 + 64) * 1024;

/// Files of the fixture folder that describe the fixtures and are not listed in the manifest.
const META_FILES: [&str; 3] = ["MANIFEST.json", "SELECTION.json", "README.md"];

/// The manifest kinds (schema 1; `packet`, a raw packet body without id, was added in M4).
const KINDS: [&str; 8] = [
    "record", "region", "nbt-gzip", "nbt-raw", "lz4block", "json", "text", "packet",
];

/// Bytes per region sector.
const SECTOR: usize = 4096;

/// What to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Action {
    /// Cut records, copy files and build derived files from the staging folder.
    Extract,
    /// Build the small region files listed under `regions`.
    Repack,
    /// Check the fixtures against `MANIFEST.json` (no staging folder needed).
    Verify,
}

/// Runs a fixtures action. `staging` defaults to `target/fixture-staging`.
pub fn run(action: Action, staging: Option<PathBuf>) -> Result<()> {
    let root = workspace_root().join(FIXTURE_DIR);
    match action {
        Action::Verify => {
            let report = verify(&root)?;
            println!(
                "fixtures OK: {} files listed, {} bytes in {FIXTURE_DIR} (budget {SIZE_BUDGET})",
                report.files, report.total_bytes
            );
            Ok(())
        }
        Action::Extract | Action::Repack => {
            let staging =
                staging.unwrap_or_else(|| workspace_root().join("target/fixture-staging"));
            ensure!(
                staging.is_dir(),
                "{} does not exist; stage the inputs first (plank-testkit tests/fixture_pull.rs)",
                staging.display()
            );
            let selection = Selection::load(&root)?;
            if action == Action::Extract {
                extract(&selection, &staging, &root)?;
            } else {
                repack(&selection, &staging, &root)?;
            }
            write_manifest(&selection, &root)
        }
    }
}

/// `SELECTION.json`: which inputs become which fixtures, and why.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    schema: u32,
    paper_build: String,
    #[serde(default)]
    records: Vec<RecordSpec>,
    #[serde(default)]
    regions: Vec<RegionSpec>,
    #[serde(default)]
    copies: Vec<CopySpec>,
    #[serde(default)]
    derived: Vec<DerivedSpec>,
}

/// One chunk record cut verbatim (`[length BE][id][payload]`) from a staged region.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordSpec {
    out: String,
    from: String,
    chunk: [i32; 2],
    reason: String,
}

/// A small region built from chosen chunks of one staged region.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RegionSpec {
    out: String,
    from: String,
    chunks: Vec<[i32; 2]>,
    reason: String,
}

/// A byte-for-byte copy.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CopySpec {
    out: String,
    from: String,
    reason: String,
    #[serde(default)]
    kind: Option<String>,
}

/// A file computed from staged inputs.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DerivedSpec {
    out: String,
    op: DerivedOp,
    from: Vec<String>,
    #[serde(default)]
    keep: Vec<String>,
    reason: String,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum DerivedOp {
    /// A probe capture (`{chunks:[{x, z, block_entities:[...]}], be_data:[...]}`) with only the
    /// `keep` fields of every block entity.
    TrimCapture,
    /// The saved `block_entities` lists of chunk records (`<region>#x,z`), verbatim, in an
    /// uncompressed NBT file `{DataVersion, chunks:[{xPos, zPos, block_entities}]}`.
    BlockEntities,
    /// The sources concatenated (a newline is added after a source that lacks one).
    Concat,
    /// One packet body from a hex capture listing (`<file>#<section>:<index>`, see
    /// [`capture_packet`]); the body must be complete in the listing.
    CapturePacket,
}

/// One output of the selection, for the manifest.
struct Output {
    path: String,
    kind: Option<String>,
    source: String,
    note: String,
}

impl Selection {
    fn load(root: &Path) -> Result<Self> {
        let path = root.join("SELECTION.json");
        let text =
            fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        let selection: Self =
            serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        ensure!(
            selection.schema == 1,
            "SELECTION.json schema {} is not 1",
            selection.schema
        );
        let mut seen = BTreeSet::new();
        for output in selection.outputs() {
            check_relative(&output.path)?;
            ensure!(
                !META_FILES.contains(&output.path.as_str()),
                "{} is reserved",
                output.path
            );
            ensure!(
                seen.insert(output.path.clone()),
                "{} is selected twice",
                output.path
            );
            ensure!(
                !output.note.trim().is_empty(),
                "{} has no reason",
                output.path
            );
        }
        Ok(selection)
    }

    /// Every output with its manifest metadata, in selection order.
    fn outputs(&self) -> Vec<Output> {
        let mut out = Vec::new();
        for r in &self.records {
            out.push(Output {
                path: r.out.clone(),
                kind: Some("record".to_owned()),
                source: format!("{}#{},{}", r.from, r.chunk[0], r.chunk[1]),
                note: r.reason.clone(),
            });
        }
        for r in &self.regions {
            let chunks: Vec<String> = r.chunks.iter().map(|[x, z]| format!("{x},{z}")).collect();
            out.push(Output {
                path: r.out.clone(),
                kind: Some("region".to_owned()),
                source: format!("{}#{}", r.from, chunks.join(";")),
                note: r.reason.clone(),
            });
        }
        for c in &self.copies {
            out.push(Output {
                path: c.out.clone(),
                kind: c.kind.clone(),
                source: c.from.clone(),
                note: c.reason.clone(),
            });
        }
        for d in &self.derived {
            out.push(Output {
                path: d.out.clone(),
                kind: None,
                source: d.from.join(" + "),
                note: d.reason.clone(),
            });
        }
        out
    }
}

/// Rejects absolute paths, `..`, backslashes and empty segments.
fn check_relative(path: &str) -> Result<()> {
    ensure!(
        !path.is_empty()
            && !path.starts_with('/')
            && !path.contains('\\')
            && path
                .split('/')
                .all(|s| !s.is_empty() && s != "." && s != ".."),
        "{path:?} is not a plain relative path"
    );
    Ok(())
}

/// Joins a `/`-separated relative path onto `base`.
fn join(base: &Path, relative: &str) -> PathBuf {
    relative
        .split('/')
        .fold(base.to_path_buf(), |p, s| p.join(s))
}

fn write_output(root: &Path, relative: &str, bytes: &[u8]) -> Result<()> {
    let path = join(root, relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, bytes).with_context(|| format!("writing {}", path.display()))?;
    println!("  {relative} ({} bytes)", bytes.len());
    Ok(())
}

fn read_staged(staging: &Path, relative: &str) -> Result<Vec<u8>> {
    check_relative(relative)?;
    let path = join(staging, relative);
    fs::read(&path).with_context(|| format!("reading staged {}", path.display()))
}

fn extract(selection: &Selection, staging: &Path, root: &Path) -> Result<()> {
    println!("records:");
    for spec in &selection.records {
        let region = Region::parse(&spec.from, read_staged(staging, &spec.from)?)?;
        let record = region.record(spec.chunk)?;
        write_output(root, &spec.out, &record.bytes)?;
    }
    println!("copies:");
    for spec in &selection.copies {
        write_output(root, &spec.out, &read_staged(staging, &spec.from)?)?;
    }
    println!("derived:");
    for spec in &selection.derived {
        let bytes = match spec.op {
            DerivedOp::TrimCapture => {
                ensure!(
                    spec.from.len() == 1,
                    "{}: trim_capture takes one source",
                    spec.out
                );
                trim_capture(&read_staged(staging, &spec.from[0])?, &spec.keep)?
            }
            DerivedOp::BlockEntities => block_entities(staging, &spec.from)?,
            DerivedOp::Concat => {
                let mut out = Vec::new();
                for source in &spec.from {
                    out.extend_from_slice(&read_staged(staging, source)?);
                    if out.last().is_some_and(|&b| b != b'\n') {
                        out.push(b'\n');
                    }
                }
                out
            }
            DerivedOp::CapturePacket => {
                ensure!(
                    spec.from.len() == 1,
                    "{}: capture_packet takes one source",
                    spec.out
                );
                let (path, packet) = spec.from[0].split_once('#').with_context(|| {
                    format!("{}: expected <file>#<section>:<index>", spec.from[0])
                })?;
                capture_packet(&read_staged(staging, path)?, packet)
                    .with_context(|| spec.from[0].clone())?
            }
        };
        write_output(root, &spec.out, &bytes)?;
    }
    Ok(())
}

fn repack(selection: &Selection, staging: &Path, root: &Path) -> Result<()> {
    println!("regions:");
    for spec in &selection.regions {
        let source = Region::parse(&spec.from, read_staged(staging, &spec.from)?)?;
        let out_coords = region_coords(&spec.out)?;
        ensure!(
            out_coords == source.coords,
            "{}: a repacked region keeps its source's coordinates ({:?})",
            spec.out,
            source.coords
        );
        let mut records = Vec::new();
        for &chunk in &spec.chunks {
            records.push((chunk, source.record(chunk)?));
        }
        write_output(root, &spec.out, &build_region(&records)?)?;
    }
    Ok(())
}

/// A staged region file.
struct Region {
    coords: (i32, i32),
    data: Vec<u8>,
    name: String,
}

/// A record cut from a region.
struct Record {
    bytes: Vec<u8>,
    timestamp: u32,
}

impl Region {
    fn parse(name: &str, data: Vec<u8>) -> Result<Self> {
        let coords = region_coords(name)?;
        ensure!(
            data.len() >= 2 * SECTOR,
            "{name}: shorter than a region header"
        );
        Ok(Self {
            coords,
            data,
            name: name.to_owned(),
        })
    }

    /// The record of `chunk`, verbatim. External (`.mcc`) and missing chunks are errors.
    fn record(&self, chunk: [i32; 2]) -> Result<Record> {
        let [x, z] = chunk;
        ensure!(
            (x.div_euclid(32), z.div_euclid(32)) == self.coords,
            "chunk {x},{z} is not in {}",
            self.name
        );
        let slot = usize::try_from(x.rem_euclid(32) + z.rem_euclid(32) * 32)?;
        let entry = be_u32(&self.data, slot * 4)?;
        ensure!(entry != 0, "{}: chunk {x},{z} is absent", self.name);
        let timestamp = be_u32(&self.data, SECTOR + slot * 4)?;
        let start = (entry >> 8) as usize * SECTOR;
        let length = be_u32(&self.data, start)? as usize;
        let end = start + 4 + length;
        ensure!(
            length > 0 && end <= self.data.len(),
            "{}: chunk {x},{z} has a damaged record",
            self.name
        );
        let bytes = self.data[start..end].to_vec();
        ensure!(
            bytes[4] & 0x80 == 0,
            "{}: chunk {x},{z} is stored externally",
            self.name
        );
        Ok(Record { bytes, timestamp })
    }
}

/// Region coordinates from a path ending in `r.<x>.<z>.mca`.
fn region_coords(path: &str) -> Result<(i32, i32)> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let parts: Vec<&str> = name.split('.').collect();
    match parts.as_slice() {
        ["r", x, z, "mca"] => Ok((x.parse()?, z.parse()?)),
        _ => bail!("{path} is not a region file (r.<x>.<z>.mca)"),
    }
}

fn be_u32(data: &[u8], at: usize) -> Result<u32> {
    let bytes = data
        .get(at..at + 4)
        .with_context(|| format!("offset {at} is past the end ({} bytes)", data.len()))?;
    Ok(u32::from_be_bytes(bytes.try_into()?))
}

/// A region holding `records` from sector 2 in order, each padded to whole sectors, with their
/// original timestamps. The file is a whole number of sectors, like one Paper closed.
fn build_region(records: &[([i32; 2], Record)]) -> Result<Vec<u8>> {
    let mut header = vec![0u8; 2 * SECTOR];
    let mut body = Vec::new();
    let mut sector = 2usize;
    for ([x, z], record) in records {
        let slot = usize::try_from(x.rem_euclid(32) + z.rem_euclid(32) * 32)?;
        let count = record.bytes.len().div_ceil(SECTOR);
        ensure!(
            count < 256,
            "chunk {x},{z} needs {count} sectors (external records unsupported)"
        );
        let entry = u32::try_from((sector << 8) | count)?;
        header[slot * 4..slot * 4 + 4].copy_from_slice(&entry.to_be_bytes());
        header[SECTOR + slot * 4..SECTOR + slot * 4 + 4]
            .copy_from_slice(&record.timestamp.to_be_bytes());
        body.extend_from_slice(&record.bytes);
        body.resize(body.len().next_multiple_of(SECTOR), 0);
        sector += count;
    }
    header.extend_from_slice(&body);
    Ok(header)
}

/// The decompressed NBT of a record (compression 1 gzip, 2 zlib, 3 none).
fn record_nbt(record: &[u8]) -> Result<Vec<u8>> {
    ensure!(record.len() >= 5, "a record has at least 5 bytes");
    let payload = &record[5..];
    let mut out = Vec::new();
    match record[4] {
        1 => {
            MultiGzDecoder::new(payload).read_to_end(&mut out)?;
        }
        2 => {
            ZlibDecoder::new(payload).read_to_end(&mut out)?;
        }
        3 => out.extend_from_slice(payload),
        id => bail!("record compression {id} cannot be decoded here"),
    }
    Ok(out)
}

/// Builds the `block_entities` NBT file from `<region>#x,z` sources.
fn block_entities(staging: &Path, sources: &[String]) -> Result<Vec<u8>> {
    let mut chunks = Vec::new();
    let mut data_version = None;
    for source in sources {
        let (path, chunk) = source
            .split_once('#')
            .with_context(|| format!("{source}: expected <region>#x,z"))?;
        let (x, z) = chunk
            .split_once(',')
            .with_context(|| format!("{source}: expected <region>#x,z"))?;
        let chunk = [x.trim().parse()?, z.trim().parse()?];
        let region = Region::parse(path, read_staged(staging, path)?)?;
        let nbt = record_nbt(&region.record(chunk)?.bytes)?;
        let root = nbt::Root::parse(&nbt)?;
        if data_version.is_none() {
            data_version = root.int("DataVersion")?;
        }
        let list = root
            .tag("block_entities")
            .with_context(|| format!("{source} has no block_entities"))?;
        ensure!(
            list.0 == nbt::LIST,
            "{source}: block_entities is not a list"
        );
        chunks.push((chunk, list.1.to_vec()));
    }
    let mut out = vec![nbt::COMPOUND, 0, 0];
    if let Some(dv) = data_version {
        nbt::put_named(&mut out, nbt::INT, "DataVersion");
        out.extend_from_slice(&dv.to_be_bytes());
    }
    nbt::put_named(&mut out, nbt::LIST, "chunks");
    out.push(nbt::COMPOUND);
    out.extend_from_slice(&i32::try_from(chunks.len())?.to_be_bytes());
    for ([x, z], list) in chunks {
        nbt::put_named(&mut out, nbt::INT, "xPos");
        out.extend_from_slice(&x.to_be_bytes());
        nbt::put_named(&mut out, nbt::INT, "zPos");
        out.extend_from_slice(&z.to_be_bytes());
        nbt::put_named(&mut out, nbt::LIST, "block_entities");
        out.extend_from_slice(&list);
        out.push(nbt::END);
    }
    out.push(nbt::END);
    Ok(out)
}

/// Keeps only the `keep` fields of every block entity of a probe capture.
/// One packet body from a capture listing: sections start with a `== <name> ...` line, packet
/// lines are `<index> <packet name> <body length> [<hex of the body, possibly truncated>]`.
/// `packet` is `<section>:<index>`; the body must be listed completely.
fn capture_packet(listing: &[u8], packet: &str) -> Result<Vec<u8>> {
    let (section, index) = packet
        .split_once(':')
        .context("expected <section>:<index>")?;
    let text = std::str::from_utf8(listing).context("the capture is not UTF-8")?;
    let mut in_section = false;
    for line in text.lines() {
        if let Some(header) = line.strip_prefix("== ") {
            in_section = header.split_whitespace().next() == Some(section);
            continue;
        }
        let mut fields = line.split_whitespace();
        if !in_section || fields.next() != Some(index) {
            continue;
        }
        let _name = fields.next().context("missing packet name")?;
        let len: usize = fields
            .next()
            .context("missing body length")?
            .parse()
            .context("bad body length")?;
        let hex = fields.next().unwrap_or_default();
        ensure!(hex.is_ascii(), "bad hex in the capture");
        ensure!(
            hex.len() == len * 2,
            "the body is listed with {} of {len} bytes",
            hex.len() / 2
        );
        return (0..len)
            .map(|i| {
                u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).context("bad hex in the capture")
            })
            .collect();
    }
    bail!("packet {index} not found in section {section}")
}

fn trim_capture(bytes: &[u8], keep: &[String]) -> Result<Vec<u8>> {
    ensure!(!keep.is_empty(), "trim_capture needs `keep` fields");
    let capture: Value = serde_json::from_slice(bytes).context("parsing the capture")?;
    let trim_entity = |entity: &Value| -> Map<String, Value> {
        let mut out = Map::new();
        if let Some(object) = entity.as_object() {
            for key in keep {
                if let Some(value) = object.get(key) {
                    out.insert(key.clone(), value.clone());
                }
            }
        }
        out
    };
    let chunks = capture
        .get("chunks")
        .and_then(Value::as_array)
        .context("the capture has no `chunks`")?
        .iter()
        .map(|chunk| {
            let entities: Vec<Value> = chunk
                .get("block_entities")
                .and_then(Value::as_array)
                .map_or_else(Vec::new, |list| {
                    list.iter().map(|e| Value::Object(trim_entity(e))).collect()
                });
            json!({ "x": chunk.get("x"), "z": chunk.get("z"), "block_entities": entities })
        })
        .collect::<Vec<_>>();
    let mut out = json!({ "chunks": chunks });
    if let Some(be_data) = capture.get("be_data").and_then(Value::as_array) {
        out["be_data"] = Value::Array(
            be_data
                .iter()
                .map(|e| Value::Object(trim_entity(e)))
                .collect(),
        );
    }
    let mut text = serde_json::to_string_pretty(&out)?;
    text.push('\n');
    Ok(text.into_bytes())
}

/// A minimal NBT walker: enough to find a root-level tag's payload bytes and copy them verbatim.
mod nbt {
    use anyhow::{Result, bail, ensure};

    pub const END: u8 = 0;
    pub const INT: u8 = 3;
    pub const LIST: u8 = 9;
    pub const COMPOUND: u8 = 10;

    /// The root compound of a file-form NBT document.
    pub struct Root<'a> {
        entries: Vec<(&'a [u8], u8, &'a [u8])>,
    }

    impl<'a> Root<'a> {
        pub fn parse(bytes: &'a [u8]) -> Result<Self> {
            ensure!(
                bytes.first() == Some(&COMPOUND),
                "the NBT root is not a compound"
            );
            let name_len = usize::from(u16::from_be_bytes([byte(bytes, 1)?, byte(bytes, 2)?]));
            let mut at = 3 + name_len;
            let mut entries = Vec::new();
            loop {
                let tag = byte(bytes, at)?;
                at += 1;
                if tag == END {
                    break;
                }
                let len = usize::from(u16::from_be_bytes([byte(bytes, at)?, byte(bytes, at + 1)?]));
                let name = slice(bytes, at + 2, len)?;
                at += 2 + len;
                let end = skip(bytes, at, tag, 0)?;
                entries.push((name, tag, slice(bytes, at, end - at)?));
                at = end;
            }
            Ok(Self { entries })
        }

        /// The type and payload bytes of a root-level tag.
        pub fn tag(&self, key: &str) -> Option<(u8, &'a [u8])> {
            self.entries
                .iter()
                .find(|(name, _, _)| *name == key.as_bytes())
                .map(|&(_, tag, payload)| (tag, payload))
        }

        /// A root-level Int.
        pub fn int(&self, key: &str) -> Result<Option<i32>> {
            match self.tag(key) {
                Some((INT, payload)) => Ok(Some(i32::from_be_bytes(payload.try_into()?))),
                Some(_) => bail!("{key} is not an Int"),
                None => Ok(None),
            }
        }
    }

    /// Appends a named tag header.
    pub fn put_named(out: &mut Vec<u8>, tag: u8, name: &str) {
        out.push(tag);
        out.extend_from_slice(&u16::try_from(name.len()).unwrap_or(u16::MAX).to_be_bytes());
        out.extend_from_slice(name.as_bytes());
    }

    fn byte(bytes: &[u8], at: usize) -> Result<u8> {
        match bytes.get(at) {
            Some(&b) => Ok(b),
            None => bail!("NBT ends early at {at}"),
        }
    }

    fn slice(bytes: &[u8], at: usize, len: usize) -> Result<&[u8]> {
        match bytes.get(at..at + len) {
            Some(s) => Ok(s),
            None => bail!("NBT ends early at {at}"),
        }
    }

    fn int_at(bytes: &[u8], at: usize) -> Result<usize> {
        let raw = i32::from_be_bytes(slice(bytes, at, 4)?.try_into()?);
        ensure!(raw >= 0, "negative NBT length {raw}");
        Ok(usize::try_from(raw)?)
    }

    /// The offset just past a payload of type `tag` starting at `at`.
    fn skip(bytes: &[u8], at: usize, tag: u8, depth: usize) -> Result<usize> {
        ensure!(depth < 512, "NBT nested too deeply");
        Ok(match tag {
            1 => at + 1,
            2 => at + 2,
            3 | 5 => at + 4,
            4 | 6 => at + 8,
            7 => at + 4 + int_at(bytes, at)?,
            8 => at + 2 + usize::from(u16::from_be_bytes([byte(bytes, at)?, byte(bytes, at + 1)?])),
            9 => {
                let element = byte(bytes, at)?;
                let count = int_at(bytes, at + 1)?;
                let mut at = at + 5;
                for _ in 0..count {
                    at = skip(bytes, at, element, depth + 1)?;
                }
                at
            }
            10 => {
                let mut at = at;
                loop {
                    let tag = byte(bytes, at)?;
                    at += 1;
                    if tag == END {
                        break at;
                    }
                    let len =
                        usize::from(u16::from_be_bytes([byte(bytes, at)?, byte(bytes, at + 1)?]));
                    at = skip(bytes, at + 2 + len, tag, depth + 1)?;
                }
            }
            11 => at + 4 + 4 * int_at(bytes, at)?,
            12 => at + 4 + 8 * int_at(bytes, at)?,
            other => bail!("unknown NBT tag type {other}"),
        })
        .and_then(|end| {
            ensure!(end <= bytes.len(), "NBT ends early");
            Ok(end)
        })
    }
}

/// The manifest kind of a fixture whose selection entry does not name one.
fn infer_kind(path: &str, bytes: &[u8]) -> &'static str {
    let ext = path
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if ext == "mca" {
        "region"
    } else if ext == "lz4b" {
        "lz4block"
    } else if ext == "json" {
        "json"
    } else if ext == "bin" {
        "packet"
    } else if ext == "txt" || ext == "md" || ext == "log" {
        "text"
    } else if bytes.starts_with(&[0x1f, 0x8b]) {
        "nbt-gzip"
    } else if bytes.first() == Some(&nbt::COMPOUND) {
        "nbt-raw"
    } else {
        "text"
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Rewrites `MANIFEST.json` from the selection and the files on disk (outputs not built yet are
/// skipped with a warning). The `created` date is kept when no entry changed.
fn write_manifest(selection: &Selection, root: &Path) -> Result<()> {
    let mut files = Vec::new();
    for output in selection.outputs() {
        let path = join(root, &output.path);
        let Ok(bytes) = fs::read(&path) else {
            println!(
                "warning: {} is not built yet; it is left out of the manifest",
                output.path
            );
            continue;
        };
        let kind = output
            .kind
            .clone()
            .unwrap_or_else(|| infer_kind(&output.path, &bytes).to_owned());
        ensure!(
            KINDS.contains(&kind.as_str()),
            "{}: unknown kind {kind}",
            output.path
        );
        files.push(json!({
            "path": output.path,
            "bytes": bytes.len(),
            "sha256": sha256_hex(&bytes),
            "kind": kind,
            "source": output.source,
            "note": output.note,
        }));
    }
    files.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    let manifest_path = root.join("MANIFEST.json");
    let previous: Option<Value> = fs::read(&manifest_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    let unchanged = previous.as_ref().and_then(|p| p.get("files"))
        == Some(&Value::Array(files.clone()))
        && previous
            .as_ref()
            .and_then(|p| p.get("paper_build"))
            .and_then(Value::as_str)
            == Some(selection.paper_build.as_str());
    if unchanged {
        println!("MANIFEST.json unchanged ({} files)", files.len());
        return Ok(());
    }
    let manifest = json!({
        "schema": 1,
        "paper_build": selection.paper_build,
        "created": today_utc(),
        "files": files,
    });
    let mut text = serde_json::to_string_pretty(&manifest)?;
    text.push('\n');
    fs::write(&manifest_path, text)?;
    println!(
        "MANIFEST.json written ({} files)",
        manifest["files"].as_array().map_or(0, Vec::len)
    );
    Ok(())
}

/// Today's date (UTC) as `YYYY-MM-DD`.
fn today_utc() -> String {
    let days = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400);
    let (y, m, d) = civil_from_days(i64::try_from(days).unwrap_or(0));
    format!("{y:04}-{m:02}-{d:02}")
}

/// Proleptic Gregorian date of a day count since 1970-01-01 (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let month = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// What `verify` checked.
#[derive(Debug, PartialEq, Eq)]
pub struct VerifyReport {
    /// Manifest entries.
    pub files: usize,
    /// Bytes of every file in the folder (fixtures and metadata).
    pub total_bytes: u64,
}

/// Checks the fixture folder `root` against its manifest (see the module docs).
pub fn verify(root: &Path) -> Result<VerifyReport> {
    let manifest_path = root.join("MANIFEST.json");
    let manifest: Value = serde_json::from_slice(
        &fs::read(&manifest_path)
            .with_context(|| format!("reading {}", manifest_path.display()))?,
    )
    .context("parsing MANIFEST.json")?;
    ensure!(manifest["schema"] == 1, "MANIFEST.json schema is not 1");
    for key in ["paper_build", "created"] {
        ensure!(manifest[key].is_string(), "MANIFEST.json has no `{key}`");
    }
    let entries = manifest["files"]
        .as_array()
        .context("MANIFEST.json has no `files` array")?;
    let readme = fs::read_to_string(root.join("README.md")).context("reading README.md")?;
    let mut problems = Vec::new();
    let mut listed = BTreeSet::new();
    for entry in entries {
        let Some(path) = entry["path"].as_str() else {
            problems.push(format!("entry without a path: {entry}"));
            continue;
        };
        if let Err(e) = check_relative(path) {
            problems.push(e.to_string());
            continue;
        }
        if !listed.insert(path.to_owned()) {
            problems.push(format!("{path} is listed twice"));
        }
        let kind = entry["kind"].as_str().unwrap_or_default();
        if !KINDS.contains(&kind) {
            problems.push(format!("{path}: unknown kind {kind:?}"));
        }
        if entry["source"].as_str().is_none_or(str::is_empty) {
            problems.push(format!("{path}: no source"));
        }
        if !readme.contains(path) {
            problems.push(format!("{path}: not described in README.md"));
        }
        match fs::read(join(root, path)) {
            Ok(bytes) => {
                if entry["bytes"].as_u64() != Some(bytes.len() as u64) {
                    problems.push(format!(
                        "{path}: {} bytes, manifest says {}",
                        bytes.len(),
                        entry["bytes"]
                    ));
                }
                let sha = sha256_hex(&bytes);
                if entry["sha256"].as_str() != Some(sha.as_str()) {
                    problems.push(format!("{path}: sha256 {sha} does not match the manifest"));
                }
            }
            Err(e) => problems.push(format!("{path}: {e}")),
        }
    }
    let mut total_bytes = 0;
    for (relative, bytes) in walk(root)? {
        total_bytes += bytes;
        if !listed.contains(&relative) && !META_FILES.contains(&relative.as_str()) {
            problems.push(format!("{relative}: not listed in MANIFEST.json"));
        }
    }
    if total_bytes > SIZE_BUDGET {
        problems.push(format!(
            "{total_bytes} bytes exceed the fixture budget of {SIZE_BUDGET} bytes"
        ));
    }
    if root.join("SELECTION.json").exists() {
        match Selection::load(root) {
            Ok(selection) => {
                for output in selection.outputs() {
                    if !listed.contains(&output.path) {
                        problems.push(format!(
                            "{}: selected but not in MANIFEST.json",
                            output.path
                        ));
                    }
                }
            }
            Err(e) => problems.push(format!("SELECTION.json: {e:#}")),
        }
    } else {
        problems.push("SELECTION.json is missing".to_owned());
    }
    if !problems.is_empty() {
        bail!(
            "{} fixture problem(s) in {}:\n  {}",
            problems.len(),
            root.display(),
            problems.join("\n  ")
        );
    }
    Ok(VerifyReport {
        files: entries.len(),
        total_bytes,
    })
}

/// Every file under `root` as (`/`-separated relative path, size).
fn walk(root: &Path) -> Result<Vec<(String, u64)>> {
    fn go(base: &Path, dir: &Path, out: &mut Vec<(String, u64)>) -> Result<()> {
        for entry in fs::read_dir(dir).with_context(|| format!("listing {}", dir.display()))? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                go(base, &path, out)?;
            } else {
                let relative = path
                    .strip_prefix(base)?
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/");
                out.push((relative, entry.metadata()?.len()));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    go(root, root, &mut out)?;
    out.sort();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use flate2::Compression;
    use flate2::write::ZlibEncoder;

    use super::*;

    fn record(id: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = u32::try_from(payload.len() + 1)
            .unwrap()
            .to_be_bytes()
            .to_vec();
        out.push(id);
        out.extend_from_slice(payload);
        out
    }

    /// A tiny chunk NBT: `{DataVersion: 5023, block_entities: [{id: "a"}], Status: "x"}`.
    fn chunk_nbt() -> Vec<u8> {
        let mut out = vec![nbt::COMPOUND, 0, 0];
        nbt::put_named(&mut out, nbt::INT, "DataVersion");
        out.extend_from_slice(&5023i32.to_be_bytes());
        nbt::put_named(&mut out, nbt::LIST, "block_entities");
        out.push(nbt::COMPOUND);
        out.extend_from_slice(&1i32.to_be_bytes());
        nbt::put_named(&mut out, 8, "id");
        out.extend_from_slice(&1u16.to_be_bytes());
        out.push(b'a');
        out.push(nbt::END);
        nbt::put_named(&mut out, 8, "Status");
        out.extend_from_slice(&1u16.to_be_bytes());
        out.push(b'x');
        out.push(nbt::END);
        out
    }

    fn zlib(bytes: &[u8]) -> Vec<u8> {
        let mut e = ZlibEncoder::new(Vec::new(), Compression::default());
        e.write_all(bytes).unwrap();
        e.finish().unwrap()
    }

    #[test]
    fn regions_round_trip_through_repacking() {
        let small = record(2, &zlib(&chunk_nbt()));
        // Larger than one sector, so the next record starts two sectors later.
        let large = record(3, &[7u8; 5000]);
        let region = build_region(&[
            (
                [1, 2],
                Record {
                    bytes: small.clone(),
                    timestamp: 11,
                },
            ),
            (
                [-31, -32],
                Record {
                    bytes: large.clone(),
                    timestamp: 12,
                },
            ),
            (
                [5, 0],
                Record {
                    bytes: small.clone(),
                    timestamp: 13,
                },
            ),
        ])
        .unwrap();
        assert_eq!(region.len() % SECTOR, 0, "repacked regions are padded");
        assert_eq!(region.len(), (2 + 1 + 2 + 1) * SECTOR);
        assert_eq!(
            &region[2 * SECTOR..2 * SECTOR + small.len()],
            small.as_slice()
        );
        let parsed = Region::parse("x/r.0.0.mca", region).unwrap();
        let got = parsed.record([1, 2]).unwrap();
        assert_eq!(got.bytes, small);
        assert_eq!(got.timestamp, 11);
        assert_eq!(parsed.record([5, 0]).unwrap().timestamp, 13);
        assert!(parsed.record([2, 2]).is_err(), "absent chunk");
        assert!(parsed.record([40, 2]).is_err(), "chunk of another region");
        // (-31, -32) shares the slot arithmetic of (1, 0) but belongs to region (-1, -1).
        let other = Region::parse("r.-1.-1.mca", parsed.data.clone()).unwrap();
        assert_eq!(other.record([-31, -32]).unwrap().bytes, large);
        assert!(
            Region::parse("r.0.0.mca", vec![0; 100]).is_err(),
            "short header"
        );
    }

    #[test]
    fn external_records_are_refused() {
        let stub = vec![0, 0, 0, 1, 0x82];
        let region = build_region(&[(
            [0, 0],
            Record {
                bytes: stub,
                timestamp: 0,
            },
        )])
        .unwrap();
        let parsed = Region::parse("r.0.0.mca", region).unwrap();
        assert!(parsed.record([0, 0]).is_err());
    }

    #[test]
    fn nbt_walker_finds_root_tags() {
        let bytes = chunk_nbt();
        let root = nbt::Root::parse(&bytes).unwrap();
        assert_eq!(root.int("DataVersion").unwrap(), Some(5023));
        let (tag, payload) = root.tag("block_entities").unwrap();
        assert_eq!(tag, nbt::LIST);
        assert_eq!(payload[0], nbt::COMPOUND);
        assert_eq!(root.tag("missing"), None);
        assert!(root.int("Status").is_err());
        assert!(nbt::Root::parse(&bytes[..bytes.len() - 3]).is_err());
        assert_eq!(record_nbt(&record(2, &zlib(&bytes))).unwrap(), bytes);
        assert_eq!(record_nbt(&record(3, &bytes)).unwrap(), bytes);
        assert!(record_nbt(&record(4, &bytes)).is_err());
    }

    #[test]
    fn captures_are_trimmed() {
        let capture = br#"{"chunks":[{"x":0,"z":0,"t":1.5,"block_entities":[
            {"x":1,"y":-60,"z":4,"packed_xz":20,"type":"minecraft:sign","type_id":7,
             "tag":"{...}","keys":["a"],"raw_hex":"00"}]}],
            "be_data":[{"x":17,"y":-60,"z":1,"type":"minecraft:sign","tag":"t","raw_hex":"0a00"}],
            "packets":[1,2]}"#;
        let keep: Vec<String> = ["x", "y", "z", "packed_xz", "type", "type_id", "raw_hex"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let out: Value = serde_json::from_slice(&trim_capture(capture, &keep).unwrap()).unwrap();
        let entity = &out["chunks"][0]["block_entities"][0];
        assert_eq!(entity.as_object().unwrap().len(), 7);
        assert_eq!(entity["raw_hex"], "00");
        assert!(entity.get("tag").is_none());
        assert!(out["chunks"][0].get("t").is_none());
        assert!(out.get("packets").is_none());
        assert_eq!(out["be_data"][0]["raw_hex"], "0a00");
        assert!(out["be_data"][0].get("tag").is_none());
    }

    #[test]
    fn paths_and_kinds() {
        assert!(check_relative("chunks/flat.full.0.0").is_ok());
        for bad in ["", "/abs", "a/../b", "a\\b", "a//b", "./a"] {
            assert!(check_relative(bad).is_err(), "{bad:?}");
        }
        assert_eq!(region_coords("a/b/r.-1.0.mca").unwrap(), (-1, 0));
        assert!(region_coords("a/c.0.0.mcc").is_err());
        assert_eq!(infer_kind("x/level.dat", &[0x1f, 0x8b, 8]), "nbt-gzip");
        assert_eq!(infer_kind("x/a.nbt", &[10, 0, 0]), "nbt-raw");
        assert_eq!(infer_kind("x/a.lz4b", b"LZ4Block"), "lz4block");
        assert_eq!(infer_kind("x/r.0.0.mca", &[]), "region");
        assert_eq!(infer_kind("x/a.json", b"{}"), "json");
        assert_eq!(infer_kind("x/a.txt", b"hi"), "text");
        assert_eq!(infer_kind("m4/a.bin", &[10, 0]), "packet");
    }

    #[test]
    fn capture_packets_are_cut_from_their_section() {
        let listing = b"== A after B joins\n 266 minecraft:bundle_delimiter 0 \n \
            267 minecraft:rotate_head 2 10de\n 268 minecraft:commands 715 2f00\n\
            == B whole play\n 267 minecraft:rotate_head 2 11ff\n";
        assert_eq!(capture_packet(listing, "A:267").unwrap(), [0x10, 0xde]);
        assert_eq!(capture_packet(listing, "B:267").unwrap(), [0x11, 0xff]);
        assert!(capture_packet(listing, "A:266").unwrap().is_empty());
        // Truncated bodies and missing packets are refused.
        assert!(capture_packet(listing, "A:268").is_err());
        assert!(capture_packet(listing, "B:999").is_err());
        assert!(capture_packet(listing, "267").is_err());
    }

    #[test]
    fn dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_771), (2026, 11, 14));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
        assert_eq!(today_utc().len(), 10);
    }

    /// The committed fixtures pass `verify` (the same check as the CI policy job).
    #[test]
    fn committed_fixtures_verify() {
        let report = verify(&workspace_root().join(FIXTURE_DIR)).unwrap();
        assert!(report.files > 0);
        assert!(report.total_bytes <= SIZE_BUDGET);
    }

    #[test]
    fn verify_detects_tampering() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("a.bin"), b"abc").unwrap();
        fs::write(
            root.join("SELECTION.json"),
            r#"{"schema":1,"paper_build":"x","copies":[{"out":"a.bin","from":"s/a.bin","reason":"r"}]}"#,
        )
        .unwrap();
        fs::write(root.join("README.md"), "a.bin: test\n").unwrap();
        let manifest = json!({"schema":1,"paper_build":"x","created":"2026-01-01","files":[
            {"path":"a.bin","bytes":3,"sha256":sha256_hex(b"abc"),"kind":"text","source":"s/a.bin","note":"r"}]});
        fs::write(root.join("MANIFEST.json"), manifest.to_string()).unwrap();
        verify(root).unwrap();

        fs::write(root.join("a.bin"), b"abd").unwrap();
        let err = verify(root).unwrap_err().to_string();
        assert!(err.contains("sha256"), "{err}");
        fs::write(root.join("a.bin"), b"abc").unwrap();

        fs::write(root.join("stray.bin"), b"x").unwrap();
        let err = verify(root).unwrap_err().to_string();
        assert!(err.contains("stray.bin: not listed"), "{err}");
        fs::remove_file(root.join("stray.bin")).unwrap();

        fs::write(root.join("README.md"), "nothing\n").unwrap();
        let err = verify(root).unwrap_err().to_string();
        assert!(err.contains("not described in README.md"), "{err}");
        fs::write(root.join("README.md"), "a.bin\n").unwrap();

        let big = vec![0u8; usize::try_from(SIZE_BUDGET).unwrap() + 1];
        fs::write(root.join("a.bin"), &big).unwrap();
        let err = verify(root).unwrap_err().to_string();
        assert!(err.contains("exceed the fixture budget"), "{err}");
    }
}
