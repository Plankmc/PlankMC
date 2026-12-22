//! Structure templates, read from the official server jar at runtime.
//!
//! Configured features (fossils, the desert well) and the structures place vanilla structure
//! templates: gzipped NBT files under `data/<ns>/structure/` in the server jar. Plank may not
//! redistribute them, so they are read from the runtime jar and converted to the dense-grid JSON
//! `plank_data::worldgen::structure_template` serves.
//!
//! [`Assets::templates`] collects the ids the world generation data names:
//!
//! * the configured features (fossil and template features);
//! * the jigsaw structures use: every start pool and pool alias target, each pool's fallback and
//!   element locations, and the `pool` of every jigsaw block of every collected template,
//!   followed transitively;
//! * the legacy (non-jigsaw) template folders: `igloo`, `shipwreck`, `underwater_ruin`,
//!   `ruined_portal`, `woodland_mansion`, `end_city` and `nether_fossils`.
//!
//! and reads each template out of the jar. An id the jar does not hold becomes
//! `{"missing": true}` (vanilla treats it as an empty template).
//!
//! The dense form of one template is either `{"missing": true}` or
//!
//! * `size`: `[x, y, z]`;
//! * `palettes`: one or more lists of block states in the data-pack form (`"id"` or
//!   `{"id", "properties"}`); every palette applies to the same grid (shipwrecks have several);
//! * `grid`: `x * y * z` cells in y, then z, then x order (x varies fastest); each cell is one
//!   character, or two when a palette has more than 92 states, naming a palette index
//!   (`ALPHABET[index + 1]`, base 93 for two characters); the first alphabet character, a
//!   space, means "no block";
//! * `block_entities`: `[x, y, z, nbt]` for the blocks that carry NBT;
//! * `entities`: `{"pos": [d, d, d], "block_pos": [i, i, i], "nbt": {...}}`.
//!
//! The alphabet is the printable ASCII characters other than `"` and `\`, in code point order.
//!
//! NBT keeps its types: ints, strings, doubles, lists (arrays) and compounds are plain JSON;
//! the types JSON loses are wrapped as `{"@b": n}` (byte), `{"@s": n}` (short), `{"@l": n}`
//! (long), `{"@f": x}` (float), `{"@B": [..]}`, `{"@I": [..]}` and `{"@L": [..]}` (byte, int
//! and long arrays). A real compound never has a key starting with `@`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail, ensure};
use plank_nbt::{Compound, Tag};
use serde_json::{Map, Value, json};

use crate::cache::{Assets, sha1_hex, write_atomic_with};

/// The structure folder of the server jar.
pub const STRUCTURE_DIR: &str = "data/minecraft/structure/";

/// The number of templates the structure layers need: 1,477 for the structures (one of them
/// missing from the jar; 167 are bastion templates, 20 end city and 14 nether fossil ones)
/// plus 28 for the configured features. Used by the developer tools to check a release.
pub const EXPECTED_TEMPLATES: usize = 1477 + 28;

/// The legacy template folders (structures that do not use jigsaw pools).
const LEGACY_FOLDERS: [&str; 7] = [
    "igloo/",
    "shipwreck/",
    "underwater_ruin/",
    "ruined_portal/",
    "woodland_mansion/",
    "end_city/",
    "nether_fossils/",
];

/// Printable ASCII without `"` and `\`; the first character is "no block".
const ALPHABET: &[u8] =
    b" !#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[]^_`abcdefghijklmnopqrstuvwxyz{|}~";

/// The format of the converted templates, part of the cached table's file name. Raise it
/// whenever the converter's output changes, so a table from an older converter is not used.
const TEMPLATE_FORMAT: u32 = 1;

/// The length of the checksum line that starts a cached table: a SHA-1 in hex.
const CHECKSUM_LEN: usize = 40;

/// The most palette states a one-character cell can name (the alphabet minus the reserved one).
const ONE_CHAR_STATES: usize = ALPHABET.len() - 1;

/// The world generation tables the collection reads, as `(id, minified JSON)` slices
/// sorted by id (the installed tables of `plank_data::worldgen`).
pub struct TemplateSelection<'a> {
    /// `minecraft:worldgen/feature` entries.
    pub features: &'a [(&'a str, &'a str)],
    /// `minecraft:worldgen/template_pool` entries.
    pub template_pools: &'a [(&'a str, &'a str)],
    /// `minecraft:worldgen/structure` entries.
    pub structures: &'a [(&'a str, &'a str)],
}

/// Looks `id` up in a `(id, JSON)` table sorted by id.
fn table_get<'a>(table: &'a [(&'a str, &'a str)], id: &str) -> Option<&'a str> {
    table
        .binary_search_by(|(entry, _)| (*entry).cmp(id))
        .ok()
        .map(|index| table[index].1)
}

/// The family of a template id: the first path segment (`misc` when there is none).
pub fn family(id: &str) -> &str {
    let path = id.split_once(':').map_or(id, |(_, path)| path);
    path.split_once('/').map_or("misc", |(family, _)| family)
}

impl Assets {
    /// Reads and converts every template the world generation data names, sorted by id, under
    /// the release of this jar, whichever one the calling thread has selected.
    ///
    /// The converted table is cached beside the jars, named by the inner jar's pin and the
    /// converter's format, with a checksum of its content, so a host converts the templates
    /// once and every later process only parses the cached JSON.
    ///
    /// Each template is read from the jar once: pool discovery converts the templates it scans
    /// instead of reading them again afterwards, and the remaining templates are converted
    /// after discovery. The conversion runs on scoped threads sized to the available
    /// processors (start-up work only); the result is ordered by id whatever the thread
    /// count, so the table and the cache file are byte-identical to a sequential conversion.
    pub fn templates(&self, selection: &TemplateSelection<'_>) -> Result<Vec<(String, String)>> {
        let release = plank_data::GameVersion::parse(self.version().id)
            .with_context(|| format!("{} is not a supported release", self.version().id))?;
        let cache = self.derived_templates_path();
        if let Some(cached) = read_derived(&cache) {
            return Ok(cached);
        }
        let out = self.convert(selection, release)?;
        write_derived(&cache, &out);
        tracing::debug!(
            "read {} structure templates from {}",
            out.len(),
            self.server_jar().display()
        );
        Ok(out)
    }

    /// Converts the selected templates of the inner jar under `release`, which every
    /// converting thread selects.
    fn convert(
        &self,
        selection: &TemplateSelection<'_>,
        release: plank_data::GameVersion,
    ) -> Result<Vec<(String, String)>> {
        let file = fs::File::open(self.server_jar())
            .with_context(|| format!("opening {}", self.server_jar().display()))?;
        let mut archive = zip::ZipArchive::new(file)?;
        let out = collect_and_convert(&mut archive, selection, release)?
            .into_iter()
            .collect();
        Ok(out)
    }

    /// Where the converted template table is cached: beside the jars, named by the inner
    /// jar's pin and the converter's format.
    fn derived_templates_path(&self) -> PathBuf {
        let sha1 = &self.version().inner_sha1[..12.min(self.version().inner_sha1.len())];
        self.server_jar().with_file_name(format!(
            "mojang_{}-{sha1}-f{TEMPLATE_FORMAT}.templates.json",
            self.version().id
        ))
    }
}

/// The cached table at `path`: the checksum of the JSON on the first line, then the JSON.
/// `None` when there is none, or when it is damaged.
fn read_derived(path: &Path) -> Option<Vec<(String, String)>> {
    let bytes = fs::read(path).ok()?;
    let table = bytes
        .split_at_checked(CHECKSUM_LEN)
        .and_then(|(checksum, rest)| {
            let json = rest.strip_prefix(b"\n")?;
            (checksum == sha1_hex(json).as_bytes()).then_some(json)
        })
        .and_then(|json| serde_json::from_slice::<BTreeMap<String, String>>(json).ok());
    if table.is_none() {
        tracing::debug!(
            "the cached structure templates in {} are damaged; converting them again",
            path.display()
        );
    } else {
        tracing::debug!("using the cached structure templates in {}", path.display());
    }
    Some(table?.into_iter().collect())
}

/// Caches the converted table at `path` in the form [`read_derived`] reads.
fn write_derived(path: &Path, templates: &[(String, String)]) {
    let table: BTreeMap<&String, &String> =
        templates.iter().map(|(id, entry)| (id, entry)).collect();
    if let Ok(json) = serde_json::to_vec(&table) {
        // Best effort: a read-only cache still serves the templates, just slower.
        let _ = write_atomic_with(path, |file| {
            writeln!(file, "{}", sha1_hex(&json))?;
            file.write_all(&json)?;
            Ok(())
        });
    }
}

/// The dense form of one template (see the module documentation).
pub fn dense_template(root: &Compound) -> Result<Value> {
    let size = ints(root.list("size").context("no size")?)?;
    ensure!(size.len() == 3, "size must have three components");
    let dims = size
        .iter()
        .map(|&d| usize::try_from(d).context("negative size"))
        .collect::<Result<Vec<_>>>()?;
    let (sx, sy, sz) = (dims[0], dims[1], dims[2]);
    let lists: Vec<&[Tag]> = match root.list("palettes") {
        Some(lists) => lists
            .iter()
            .map(|list| match list {
                Tag::List(entries) => Ok(entries.as_slice()),
                _ => bail!("palettes must be lists"),
            })
            .collect::<Result<_>>()?,
        None => vec![root.list("palette").context("no palette")?],
    };
    ensure!(!lists.is_empty(), "no palettes");
    let palettes = lists.into_iter().map(palette).collect::<Result<Vec<_>>>()?;
    let states = palettes.iter().map(Vec::len).max().unwrap_or(0);
    let wide = states > ONE_CHAR_STATES;
    ensure!(
        states < ALPHABET.len() * ALPHABET.len(),
        "palette too large"
    );
    let cell = |index: Option<usize>| -> String {
        let value = index.map_or(0, |index| index + 1);
        if wide {
            let base = ALPHABET.len();
            format!(
                "{}{}",
                char::from(ALPHABET[value / base]),
                char::from(ALPHABET[value % base])
            )
        } else {
            char::from(ALPHABET[value]).to_string()
        }
    };
    let mut cells: Vec<Option<usize>> = vec![None; sx * sy * sz];
    let mut block_entities = Vec::new();
    for block in root.list("blocks").context("no blocks")? {
        let Tag::Compound(block) = block else {
            bail!("blocks must be compounds");
        };
        let pos = ints(block.list("pos").context("block without pos")?)?;
        ensure!(pos.len() == 3, "block pos must have three components");
        let state = usize::try_from(block.int("state").context("block without state")?)?;
        ensure!(state < states, "block state {state} outside the palette");
        let at: Vec<usize> = pos
            .iter()
            .map(|&p| usize::try_from(p).context("negative block pos"))
            .collect::<Result<_>>()?;
        ensure!(
            at[0] < sx && at[1] < sy && at[2] < sz,
            "block outside the template"
        );
        let slot = &mut cells[(at[1] * sz + at[2]) * sx + at[0]];
        ensure!(slot.is_none(), "two blocks at {pos:?}");
        *slot = Some(state);
        if let Some(nbt) = block.compound("nbt") {
            block_entities.push((
                (pos[1], pos[2], pos[0]),
                json!([pos[0], pos[1], pos[2], compound_json(nbt)?]),
            ));
        }
    }
    block_entities.sort_by_key(|(key, _)| *key);
    let grid: String = cells.into_iter().map(cell).collect();
    let mut entities = Vec::new();
    for entity in root.list("entities").unwrap_or_default() {
        let Tag::Compound(entity) = entity else {
            bail!("entities must be compounds");
        };
        let pos = entity.list("pos").context("entity without pos")?;
        let block_pos = ints(entity.list("blockPos").context("entity without blockPos")?)?;
        entities.push(json!({
            "pos": pos.iter().map(tag_json).collect::<Result<Vec<_>>>()?,
            "block_pos": block_pos,
            "nbt": compound_json(entity.compound("nbt").context("entity without nbt")?)?,
        }));
    }
    let mut out = Map::new();
    out.insert("size".into(), json!(size));
    out.insert("palettes".into(), json!(palettes));
    out.insert("grid".into(), Value::String(grid));
    if !block_entities.is_empty() {
        out.insert(
            "block_entities".into(),
            Value::Array(block_entities.into_iter().map(|(_, value)| value).collect()),
        );
    }
    if !entities.is_empty() {
        out.insert("entities".into(), Value::Array(entities));
    }
    Ok(Value::Object(out))
}

/// The jar entry holding the template `id`.
fn entry_name(id: &str) -> String {
    let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
    format!("data/{namespace}/structure/{path}.nbt")
}

/// The compressed bytes of the template `id` from the jar, or `None` when the jar does not
/// hold it.
fn read_entry(archive: &mut zip::ZipArchive<fs::File>, id: &str) -> Result<Option<Vec<u8>>> {
    let entry = entry_name(id);
    let mut compressed = Vec::new();
    match archive.by_name(&entry) {
        Ok(mut file) => file.read_to_end(&mut compressed)?,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("reading {entry}")),
    };
    Ok(Some(compressed))
}

/// The decoded template of compressed `entry` bytes.
fn decode_entry(id: &str, compressed: Option<&[u8]>) -> Result<Option<Compound>> {
    let Some(compressed) = compressed else {
        return Ok(None);
    };
    let entry = entry_name(id);
    let mut bytes = Vec::new();
    flate2::read::GzDecoder::new(compressed).read_to_end(&mut bytes)?;
    let (_, root) =
        plank_nbt::from_file_bytes(&bytes).with_context(|| format!("decoding {entry}"))?;
    Ok(Some(root))
}

/// Decodes one entry and applies `process`, under the served `version` (the dense
/// conversion reads version-selected block data).
fn run_one<U, F>(
    id: &str,
    compressed: Option<&[u8]>,
    version: plank_data::GameVersion,
    process: &F,
) -> Result<U>
where
    F: Fn(&str, Option<Compound>) -> Result<U>,
{
    plank_data::game_data::with_version(version, || {
        decode_entry(id, compressed).and_then(|root| process(id, root))
    })
}

/// Applies `process` to the decoded template of every id in `ids`, in input order.
///
/// The compressed entries are read first through the one archive; the decoding and the
/// processing then run on scoped threads sized to the available processors, writing into
/// indexed slots, so the output order (and the first error reported) does not depend on
/// the thread count.
fn process_batch<U, F>(
    archive: &mut zip::ZipArchive<fs::File>,
    ids: &[String],
    version: plank_data::GameVersion,
    process: F,
) -> Result<Vec<U>>
where
    U: Send,
    F: Fn(&str, Option<Compound>) -> Result<U> + Sync + Send,
{
    let mut compressed: Vec<Option<Vec<u8>>> = Vec::with_capacity(ids.len());
    for id in ids {
        compressed.push(read_entry(archive, id)?);
    }
    let threads = template_threads(ids.len());
    if threads <= 1 {
        let mut out = Vec::with_capacity(ids.len());
        for (id, entry) in ids.iter().zip(&compressed) {
            out.push(run_one(id, entry.as_deref(), version, &process)?);
        }
        return Ok(out);
    }
    let chunk_size = ids.len().div_ceil(threads);
    let mut slots: Vec<Option<Result<U>>> = (0..ids.len()).map(|_| None).collect();
    std::thread::scope(|scope| {
        for ((chunk_ids, chunk_entries), chunk_slots) in ids
            .chunks(chunk_size)
            .zip(compressed.chunks(chunk_size))
            .zip(slots.chunks_mut(chunk_size))
        {
            let process = &process;
            scope.spawn(move || {
                for ((id, entry), slot) in chunk_ids
                    .iter()
                    .zip(chunk_entries)
                    .zip(chunk_slots.iter_mut())
                {
                    *slot = Some(run_one(id, entry.as_deref(), version, process));
                }
            });
        }
    });
    let mut out = Vec::with_capacity(ids.len());
    for slot in slots {
        out.push(slot.ok_or_else(|| anyhow!("a template worker produced no result"))??);
    }
    Ok(out)
}

/// How many threads convert templates: the available processors, at most 16.
fn template_threads(count: usize) -> usize {
    if count <= 1 {
        return 1;
    }
    std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .clamp(1, 16)
        .min(count)
}

/// Every template id the configured features name, plus the legacy folders in the jar.
fn feature_and_legacy_ids(
    archive: &mut zip::ZipArchive<fs::File>,
    selection: &TemplateSelection<'_>,
) -> Result<BTreeSet<String>> {
    let mut ids = BTreeSet::new();
    for (id, json) in selection.features {
        let value: Value = serde_json::from_str(json).with_context(|| format!("feature {id}"))?;
        collect_feature_ids(&value, &mut ids)?;
    }
    let names: Vec<String> = archive
        .file_names()
        .filter_map(|name| name.ok().map(std::borrow::Cow::into_owned))
        .collect();
    for name in names {
        let Some(path) = name
            .strip_prefix(STRUCTURE_DIR)
            .and_then(|rest| rest.strip_suffix(".nbt"))
        else {
            continue;
        };
        if LEGACY_FOLDERS.iter().any(|folder| path.starts_with(folder)) {
            ids.insert(format!("minecraft:{path}"));
        }
    }
    Ok(ids)
}

/// The start pools the jigsaw structures name and their alias targets (the alias names
/// themselves are recorded so an undefined pool that is an alias is not an error).
fn start_pool_queue(
    selection: &TemplateSelection<'_>,
) -> Result<(VecDeque<String>, BTreeSet<String>)> {
    let mut queue: VecDeque<String> = VecDeque::new();
    let mut aliases = BTreeSet::new();
    for (id, json) in selection.structures {
        let structure: Value =
            serde_json::from_str(json).with_context(|| format!("structure {id}"))?;
        if structure.get("type").and_then(Value::as_str) != Some("minecraft:jigsaw") {
            continue;
        }
        queue.push_back(
            structure
                .get("start_pool")
                .and_then(Value::as_str)
                .with_context(|| format!("jigsaw structure {id} without start_pool"))?
                .to_owned(),
        );
        if let Some(bindings) = structure.get("pool_aliases") {
            collect_alias_targets(bindings, &mut queue, &mut aliases);
        }
    }
    Ok((queue, aliases))
}

/// Converts every template the features, the jigsaw structures and the legacy folders name,
/// by id. The jigsaw templates are converted as pool discovery scans them (each is read
/// once); the feature and legacy templates that discovery did not already convert follow.
fn collect_and_convert(
    archive: &mut zip::ZipArchive<fs::File>,
    selection: &TemplateSelection<'_>,
    version: plank_data::GameVersion,
) -> Result<BTreeMap<String, String>> {
    let others = feature_and_legacy_ids(archive, selection)?;
    let (mut queue, aliases) = start_pool_queue(selection)?;
    let pools = selection.template_pools;
    let mut seen_pools = BTreeSet::new();
    let mut jigsaw_ids = BTreeSet::new();
    let mut to_scan: VecDeque<String> = VecDeque::new();
    let mut converted: BTreeMap<String, String> = BTreeMap::new();
    loop {
        while let Some(pool) = queue.pop_front() {
            if pool == "minecraft:empty" || !seen_pools.insert(pool.clone()) {
                continue;
            }
            let Some(json) = table_get(pools, &pool) else {
                ensure!(
                    aliases.contains(&pool),
                    "pool {pool} is neither defined nor an alias"
                );
                continue;
            };
            let definition: Value =
                serde_json::from_str(json).with_context(|| format!("template pool {pool}"))?;
            if let Some(fallback) = definition.get("fallback").and_then(Value::as_str) {
                queue.push_back(fallback.to_owned());
            }
            let mut locations = Vec::new();
            collect_locations(&definition, &mut locations);
            for location in locations {
                if jigsaw_ids.insert(location.clone()) {
                    to_scan.push_back(location);
                }
            }
        }
        if to_scan.is_empty() {
            break;
        }
        let batch: Vec<String> = to_scan.drain(..).collect();
        let results = process_batch(archive, &batch, version, |id, root| {
            Ok(match root {
                Some(root) => {
                    let entry = serde_json::to_string(
                        &dense_template(&root).with_context(|| format!("template {id}"))?,
                    )?;
                    (entry, jigsaw_pools(&root))
                }
                None => (r#"{"missing":true}"#.to_owned(), Vec::new()),
            })
        })?;
        for (id, (entry, pools)) in batch.into_iter().zip(results) {
            queue.extend(pools);
            converted.insert(id, entry);
        }
    }

    let remaining: Vec<String> = others
        .into_iter()
        .filter(|id| !converted.contains_key(id))
        .collect();
    let entries = process_batch(archive, &remaining, version, |id, root| {
        Ok(match root {
            Some(root) => serde_json::to_string(
                &dense_template(&root).with_context(|| format!("template {id}"))?,
            )?,
            None => r#"{"missing":true}"#.to_owned(),
        })
    })?;
    for (id, entry) in remaining.into_iter().zip(entries) {
        converted.insert(id, entry);
    }
    Ok(converted)
}

/// The `pool` of every jigsaw block of a template.
fn jigsaw_pools(root: &Compound) -> Vec<String> {
    root.list("blocks")
        .unwrap_or_default()
        .iter()
        .filter_map(|block| match block {
            Tag::Compound(block) => block.compound("nbt"),
            _ => None,
        })
        .filter(|nbt| nbt.string("id") == Some("minecraft:jigsaw"))
        .filter_map(|nbt| nbt.string("pool"))
        .map(str::to_owned)
        .collect()
}

/// Every `location` string in a pool definition (nested list elements included).
fn collect_locations(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(object) => {
            for (key, child) in object {
                match (key.as_str(), child) {
                    ("location", Value::String(id)) => out.push(id.clone()),
                    _ => collect_locations(child, out),
                }
            }
        }
        Value::Array(values) => values
            .iter()
            .for_each(|child| collect_locations(child, out)),
        _ => {}
    }
}

/// Queues every pool a structure's alias bindings can resolve to, and records the alias names.
fn collect_alias_targets(
    value: &Value,
    queue: &mut VecDeque<String>,
    aliases: &mut BTreeSet<String>,
) {
    match value {
        Value::Object(object) => {
            for (key, child) in object {
                match (key.as_str(), child) {
                    ("alias", Value::String(name)) => {
                        aliases.insert(name.clone());
                    }
                    ("target", Value::String(pool)) => queue.push_back(pool.clone()),
                    ("targets", Value::Array(targets)) => {
                        for target in targets {
                            if let Some(pool) = target.get("data").and_then(Value::as_str) {
                                queue.push_back(pool.to_owned());
                            }
                        }
                    }
                    _ => collect_alias_targets(child, queue, aliases),
                }
            }
        }
        Value::Array(values) => values
            .iter()
            .for_each(|child| collect_alias_targets(child, queue, aliases)),
        _ => {}
    }
}

/// Every template id a `minecraft:fossil` or `minecraft:template` feature names, nested
/// (inline) features included.
fn collect_feature_ids(value: &Value, ids: &mut BTreeSet<String>) -> Result<()> {
    match value {
        Value::Object(object) => {
            match object.get("type").and_then(Value::as_str) {
                Some("minecraft:fossil") => {
                    for field in ["fossil_structures", "overlay_structures"] {
                        for id in object
                            .get(field)
                            .and_then(Value::as_array)
                            .with_context(|| format!("fossil feature without {field}"))?
                        {
                            ids.insert(id.as_str().context("fossil template id")?.to_owned());
                        }
                    }
                }
                Some("minecraft:template") => {
                    for entry in object
                        .get("templates")
                        .and_then(Value::as_array)
                        .context("template feature without templates")?
                    {
                        let id = entry
                            .pointer("/data/id")
                            .and_then(Value::as_str)
                            .context("template entry without data.id")?;
                        ids.insert(id.to_owned());
                    }
                }
                _ => {}
            }
            for child in object.values() {
                collect_feature_ids(child, ids)?;
            }
        }
        Value::Array(values) => {
            for child in values {
                collect_feature_ids(child, ids)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn palette(entries: &[Tag]) -> Result<Vec<Value>> {
    entries
        .iter()
        .map(|entry| {
            let Tag::Compound(entry) = entry else {
                bail!("palette entries must be compounds");
            };
            let id = entry
                .string("Name")
                .or_else(|| entry.string("id"))
                .context("palette entry without a block id")?;
            let properties = entry
                .compound("Properties")
                .or_else(|| entry.compound("properties"));
            Ok(match properties {
                Some(properties) if !properties.is_empty() => {
                    let mut map = Map::new();
                    for (name, value) in properties.iter() {
                        let Tag::String(value) = value else {
                            bail!("block properties must be strings");
                        };
                        // The running version's state: a property 26.4 added is unknown to
                        // a 26.3 session (and a block it lacks knows none of them).
                        let known = plank_data::blocks::block_in_version(id).is_some_and(|block| {
                            plank_data::blocks::property_in_version(block, name).is_some()
                        });
                        if known {
                            map.insert(name.to_owned(), Value::String(value.clone()));
                        }
                    }
                    json!({"id": id, "properties": map})
                }
                _ => Value::String(id.to_owned()),
            })
        })
        .collect()
}

fn ints(list: &[Tag]) -> Result<Vec<i32>> {
    list.iter()
        .map(|tag| match tag {
            Tag::Int(value) => Ok(*value),
            _ => bail!("expected an int list"),
        })
        .collect()
}

fn compound_json(compound: &Compound) -> Result<Value> {
    let mut map = Map::new();
    for (name, tag) in compound.iter() {
        ensure!(
            !name.starts_with('@'),
            "compound key {name} would clash with a type wrapper"
        );
        map.insert(name.to_owned(), tag_json(tag)?);
    }
    Ok(Value::Object(map))
}

fn wrap(key: &str, value: Value) -> Value {
    let mut map = Map::new();
    map.insert(key.to_owned(), value);
    Value::Object(map)
}

fn tag_json(tag: &Tag) -> Result<Value> {
    Ok(match tag {
        Tag::Byte(value) => wrap("@b", json!(value)),
        Tag::Short(value) => wrap("@s", json!(value)),
        Tag::Int(value) => json!(value),
        Tag::Long(value) => wrap("@l", json!(value)),
        Tag::Float(value) => {
            // The shortest decimal that parses back to the same float.
            let shortest: f64 = format!("{value}").parse()?;
            ensure!(shortest.is_finite(), "non-finite float");
            wrap("@f", json!(shortest))
        }
        Tag::Double(value) => {
            ensure!(value.is_finite(), "non-finite double");
            json!(value)
        }
        Tag::ByteArray(values) => wrap("@B", json!(values)),
        Tag::String(value) => json!(value),
        Tag::List(values) => Value::Array(values.iter().map(tag_json).collect::<Result<_>>()?),
        Tag::Compound(compound) => compound_json(compound)?,
        Tag::IntArray(values) => wrap("@I", json!(values)),
        Tag::LongArray(values) => wrap("@L", json!(values)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::version::GameVersion;

    fn template(size: [i32; 3], palette: Vec<Tag>, blocks: Vec<Tag>) -> Compound {
        Compound::new()
            .with(
                "size",
                Tag::List(size.iter().copied().map(Tag::Int).collect()),
            )
            .with("palette", Tag::List(palette))
            .with("blocks", Tag::List(blocks))
    }

    fn block(pos: [i32; 3], state: i32) -> Tag {
        Tag::Compound(
            Compound::new()
                .with(
                    "pos",
                    Tag::List(pos.iter().copied().map(Tag::Int).collect()),
                )
                .with("state", Tag::Int(state)),
        )
    }

    #[test]
    fn a_tiny_template_becomes_a_dense_grid() {
        let root = template(
            [2, 1, 1],
            vec![Tag::Compound(
                Compound::new().with("Name", Tag::String("minecraft:stone".into())),
            )],
            vec![block([1, 0, 0], 0)],
        );
        let dense = dense_template(&root).unwrap();
        assert_eq!(dense["size"], json!([2, 1, 1]));
        assert_eq!(dense["palettes"], json!([["minecraft:stone"]]));
        // x varies fastest: the block at x = 1 is the second cell.
        assert_eq!(dense["grid"], json!(" !"));
    }

    /// A palette property 26.4 added is dropped for a 26.3 session (its block state does
    /// not have it there).
    #[test]
    fn palette_properties_follow_the_running_version() {
        let root = template(
            [1, 1, 1],
            vec![Tag::Compound(
                Compound::new()
                    .with("Name", Tag::String("minecraft:jukebox".into()))
                    .with(
                        "Properties",
                        Tag::Compound(
                            Compound::new()
                                .with("has_record", Tag::String("true".into()))
                                .with("playlist_mode", Tag::String("false".into())),
                        ),
                    ),
            )],
            vec![block([0, 0, 0], 0)],
        );
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let dense = dense_template(&root).unwrap();
            assert_eq!(
                dense["palettes"],
                json!([[{"id": "minecraft:jukebox", "properties": {
                    "has_record": "true", "playlist_mode": "false"
                }}]])
            );
        });
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            let dense = dense_template(&root).unwrap();
            assert_eq!(
                dense["palettes"],
                json!([[{"id": "minecraft:jukebox", "properties": {
                    "has_record": "true"
                }}]])
            );
        });
    }

    #[test]
    fn block_entities_keep_typed_nbt() {
        let mut nbt = Compound::new();
        nbt.insert("id", Tag::String("minecraft:chest".into()));
        nbt.insert("Seed", Tag::Long(7));
        let entity_block = Tag::Compound(
            Compound::new()
                .with(
                    "pos",
                    Tag::List(vec![Tag::Int(0), Tag::Int(0), Tag::Int(0)]),
                )
                .with("state", Tag::Int(0))
                .with("nbt", Tag::Compound(nbt)),
        );
        let root = template(
            [1, 1, 1],
            vec![Tag::Compound(
                Compound::new().with("Name", Tag::String("minecraft:chest".into())),
            )],
            vec![entity_block],
        );
        let dense = dense_template(&root).unwrap();
        assert_eq!(
            dense["block_entities"],
            json!([[0, 0, 0, {"id": "minecraft:chest", "Seed": {"@l": 7}}]])
        );
    }

    #[test]
    fn a_wide_palette_uses_two_characters() {
        let palette: Vec<Tag> = (0..=ONE_CHAR_STATES)
            .map(|i| {
                Tag::Compound(
                    Compound::new().with("Name", Tag::String(format!("minecraft:block_{i}"))),
                )
            })
            .collect();
        let root = template([1, 1, 1], palette, vec![block([0, 0, 0], 92)]);
        let dense = dense_template(&root).unwrap();
        // State 92 is the 93rd palette entry: index + 1 = 93 in base 93 is "! " (the second
        // alphabet character, then the reserved first one).
        let grid = dense["grid"].as_str().unwrap();
        assert_eq!(grid.chars().count(), 2);
        assert_eq!(grid, "! ");
    }

    #[test]
    fn families_are_the_first_path_segment() {
        assert_eq!(family("minecraft:village/plains/houses/a"), "village");
        assert_eq!(family("minecraft:fossil/skull_1"), "fossil");
        assert_eq!(family("minecraft:empty"), "misc");
        assert_eq!(family("no_namespace"), "misc");
    }

    #[test]
    fn tables_are_looked_up_by_id() {
        let table = [("a", "1"), ("b", "2")];
        assert_eq!(table_get(&table, "a"), Some("1"));
        assert_eq!(table_get(&table, "b"), Some("2"));
        assert_eq!(table_get(&table, "c"), None);
    }

    /// SHA-1 of a template table in entry order.
    fn table_hash(entries: &[(String, String)]) -> String {
        use sha1::Digest as _;
        let mut hasher = sha1::Sha1::new();
        for (id, entry) in entries {
            hasher.update(id.as_bytes());
            hasher.update([0]);
            hasher.update(entry.as_bytes());
            hasher.update([0]);
        }
        let mut hex = String::with_capacity(40);
        for byte in hasher.finalize() {
            use std::fmt::Write as _;
            let _ = write!(hex, "{byte:02x}");
        }
        hex
    }

    /// The converted template table and the cache file written for it are pinned per
    /// version: the conversion may be reorganized, but the table installed for world
    /// generation and every byte of the cache file must stay identical, and a second
    /// start reading the cache must give the same table.
    #[test]
    fn template_table_and_cache_are_pinned_for_both_versions() {
        // (version id, table hash, cache file hash)
        const PINNED: [(&str, &str, &str); 2] = [
            (
                "26.3",
                "8d1a827a81a118afc944e9421dff012e76e528b4",
                "dde146bf01849a4a0edb69e3fabe004d1299b4cc",
            ),
            (
                "26.4",
                "d851a0387ed980d3c682e2080a4cd8b297373b6e",
                "e5aa501a30924f037c26d0ee1ce7647ece977305",
            ),
        ];
        // The template selection comes from the worldgen tables, which are read
        // from the jar.
        crate::testing::install_registries().expect("official server jar");
        for (id, pinned_table, pinned_cache) in PINNED {
            let release = crate::version::game_version(id).expect("a listed release");
            let version = plank_data::game_version::ALL
                .iter()
                .find(|version| version.name() == id)
                .copied()
                .expect("a supported version");
            let shared = crate::testing::assets_for(release).expect("official server jar");
            let dir = tempfile::tempdir().expect("a tempdir");
            let cache_dir = dir.path().join("cache");
            fs::create_dir_all(&cache_dir).expect("cache dir");
            fs::copy(
                shared.outer_jar(),
                cache_dir.join(format!("mojang_{id}.jar")),
            )
            .expect("copy the outer jar");
            fs::copy(
                shared.server_jar(),
                cache_dir.join(format!("mojang_{id}.server.jar")),
            )
            .expect("copy the server jar");
            let assets = Assets::cached(release, &cache_dir).expect("cached assets");
            let tables = plank_data::worldgen::tables(version);
            let selection = TemplateSelection {
                features: tables.features,
                template_pools: tables.template_pools,
                structures: tables.structures,
            };
            let first =
                plank_data::game_data::with_version(version, || assets.templates(&selection))
                    .expect("converted templates");
            let cache_path = assets.derived_templates_path();
            let cache_bytes = fs::read(&cache_path).expect("the cache file written");
            // The file is the checksum of the table, a newline, then the table: the pin
            // is the table's.
            let (checksum, rest) = cache_bytes.split_at(CHECKSUM_LEN);
            let json = rest.strip_prefix(b"\n").expect("a checksum line");
            assert_eq!(checksum, sha1_hex(json).as_bytes(), "{id} checksum line");
            let cache_hash = sha1_hex(json);
            let first_hash = table_hash(&first);
            assert_eq!(first_hash, pinned_table, "{id} template table");
            assert_eq!(cache_hash, pinned_cache, "{id} template cache file");
            assert_eq!(first.len(), EXPECTED_TEMPLATES, "{id} template count");
            // The installed table reads back identical.
            plank_data::worldgen::install_structure_templates_for(version, first.clone());
            let installed: Vec<(String, String)> =
                plank_data::game_data::with_version(version, || {
                    let mut ids: Vec<&str> =
                        plank_data::worldgen::structure_template_ids().collect();
                    ids.sort_unstable();
                    ids.iter()
                        .map(|id| {
                            (
                                (*id).to_owned(),
                                plank_data::worldgen::structure_template_for(version, id)
                                    .expect("an installed template")
                                    .to_owned(),
                            )
                        })
                        .collect()
                });
            assert_eq!(table_hash(&installed), first_hash, "{id} installed table");
            // A second start reads the cache and gives the same table.
            let second =
                plank_data::game_data::with_version(version, || assets.templates(&selection))
                    .expect("templates from the cache");
            assert_eq!(second, first, "{id} cached table");
            assert_eq!(
                fs::read(&cache_path).expect("the cache file"),
                cache_bytes,
                "{id} cache file after the second start"
            );
        }
    }

    const INNER_NAME: &str = "META-INF/versions/invented/server.jar";
    const ID: &str = "minecraft:igloo/top";

    /// An invented release `id` with one legacy-folder template, in its own cache folder.
    struct Jar {
        dir: tempfile::TempDir,
        assets: Assets,
    }

    impl Jar {
        fn new(id: &'static str, palette_entry: Compound) -> Self {
            Self::with_templates(id, palette_entry, &["top"])
        }

        /// The release `id` holding one such template under each name of the folder.
        fn with_templates(id: &'static str, palette_entry: Compound, names: &[&str]) -> Self {
            let root = template(
                [1, 1, 1],
                vec![Tag::Compound(palette_entry)],
                vec![block([0, 0, 0], 0)],
            );
            let mut network = Vec::new();
            plank_nbt::write_network(&Tag::Compound(root), &mut network).unwrap();
            // The file form names its root compound (with the empty name).
            network.splice(1..1, [0, 0]);
            let mut gzip =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            gzip.write_all(&network).unwrap();
            let bytes = gzip.finish().unwrap();
            let entries: Vec<(String, &[u8])> = names
                .iter()
                .map(|name| {
                    (
                        format!("data/minecraft/structure/igloo/{name}.nbt"),
                        bytes.as_slice(),
                    )
                })
                .collect();
            let inner = zip_of(&entries);
            let outer = zip_of(&[(INNER_NAME.to_owned(), inner.as_slice())]);
            let version = Box::leak(Box::new(GameVersion {
                id,
                server_sha1: sha1_hex(&outer).leak(),
                inner_sha1: sha1_hex(&inner).leak(),
                inner_jar: INNER_NAME,
            }));
            let dir = tempfile::tempdir().unwrap();
            fs::write(dir.path().join(format!("mojang_{id}.jar")), outer).unwrap();
            let assets = Assets::cached(version, dir.path()).unwrap();
            Self { dir, assets }
        }

        fn stone() -> Self {
            Self::new(
                "26.3",
                Compound::new().with("Name", Tag::String("minecraft:stone".into())),
            )
        }

        fn templates(&self) -> Vec<(String, String)> {
            self.assets
                .templates(&TemplateSelection {
                    features: &[],
                    template_pools: &[],
                    structures: &[],
                })
                .unwrap()
        }

        /// Where the table converted before the inner pin named it was cached.
        fn old_name(&self) -> PathBuf {
            let version = self.assets.version();
            self.dir.path().join(format!(
                "mojang_{}-{}.templates.json",
                version.id,
                &version.server_sha1[..12]
            ))
        }

        fn converted(&self) -> PathBuf {
            fs::read_dir(self.dir.path())
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| path.to_string_lossy().ends_with(".templates.json"))
                .expect("the converted table is cached")
        }
    }

    fn zip_of(entries: &[(String, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, bytes) in entries {
            writer.start_file(name, options).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    /// A damaged cached table is converted again and written again.
    fn assert_converted_again(damage: impl Fn(String) -> String) {
        let jar = Jar::stone();
        let right = jar.templates();
        assert_eq!(right[0].0, ID);
        assert!(right[0].1.contains("minecraft:stone"), "{right:?}");
        let path = jar.converted();
        let written = fs::read_to_string(&path).unwrap();
        let damaged = damage(written.clone());
        assert_ne!(damaged, written);
        fs::write(&path, damaged).unwrap();
        assert_eq!(jar.templates(), right);
        assert_eq!(fs::read_to_string(&path).unwrap(), written);
    }

    #[test]
    fn an_edited_cached_table_that_still_parses_is_converted_again() {
        assert_converted_again(|text| text.replace("minecraft:stone", "minecraft:gravel"));
    }

    #[test]
    fn a_cut_cached_table_is_converted_again() {
        assert_converted_again(|text| text[..text.len() / 2].to_owned());
    }

    #[test]
    fn a_table_under_the_outer_pin_is_not_read_and_stays() {
        let jar = Jar::stone();
        let old = r#"{"minecraft:igloo/top":"{\"missing\":true}"}"#;
        fs::write(jar.old_name(), old).unwrap();
        assert!(jar.templates()[0].1.contains("minecraft:stone"));
        assert_eq!(fs::read_to_string(jar.old_name()).unwrap(), old);
    }

    /// The release of the jar decides which properties its templates keep, whatever the
    /// thread has selected.
    #[test]
    fn a_jar_is_converted_under_its_own_release() {
        let names: Vec<String> = (0..32).map(|n| format!("room_{n}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let jar = Jar::with_templates(
            "26.4",
            Compound::new()
                .with("Name", Tag::String("minecraft:jukebox".into()))
                .with(
                    "Properties",
                    Tag::Compound(
                        Compound::new().with("playlist_mode", Tag::String("false".into())),
                    ),
                ),
            &names,
        );
        let templates =
            plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || jar.templates());
        assert_eq!(templates.len(), names.len());
        assert!(
            template_threads(templates.len()) > 1,
            "the conversion must use more than one thread"
        );
        assert!(
            templates
                .iter()
                .all(|(_, entry)| entry.contains("playlist_mode")),
            "{templates:?}"
        );
    }
}
