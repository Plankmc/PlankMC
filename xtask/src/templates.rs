//! Structure templates (M12, layers 6 and 7).
//!
//! Configured features (fossils, the desert well) and the structures place vanilla structure
//! templates: gzipped NBT files under `data/<ns>/structure/` in the server jar. This step
//! collects the ids
//!
//! * the configured features in `worldgen/feature.json` name;
//! * the jigsaw structures use: every start pool and pool alias target, each pool's
//!   fallback and element locations, and the `pool` of every jigsaw block of every collected
//!   template, followed transitively;
//! * the legacy (non-jigsaw) template folders: `igloo`, `shipwreck`, `underwater_ruin`,
//!   `ruined_portal`, `woodland_mansion`, `end_city` and `nether_fossils`;
//!
//! reads each template out of the jar and writes one file per family (the first path segment
//! of the id) to `data/<version>/worldgen/structure_template/<family>.json`.
//!
//! A family file is a JSON object `{id: template}` with one entry per line, so `plank-data`
//! can index it without parsing it and diffs stay local. An entry is either `{"missing":
//! true}` (an id a pool names that the jar does not hold: vanilla treats it as an empty
//! template) or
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
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use plank_nbt::{Compound, Tag};
use serde_json::{Map, Value, json};

/// The directory (under `worldgen/`) holding the family files.
pub const STRUCTURE_TEMPLATE_DIR: &str = "structure_template";

/// The generated table of `(family, family file contents)`.
pub const STRUCTURE_TEMPLATE_TABLE: &str = "STRUCTURE_TEMPLATE_FAMILIES";

/// The number of templates the structure layers need: 1,477 for the structures (one of them
/// missing from the jar; 167 are bastion templates, 20 end city and 14 nether fossil ones)
/// plus 28 for the configured features.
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

/// The most palette states a one-character cell can name (the alphabet minus the reserved one).
const ONE_CHAR_STATES: usize = ALPHABET.len() - 1;

/// Refreshes the family files in `worldgen_dir/structure_template/` from the templates in
/// `inner_jar`.
pub fn write(inner_jar: &Path, worldgen_dir: &Path) -> Result<()> {
    let mut archive = zip::ZipArchive::new(fs::File::open(inner_jar)?)?;
    let ids = collect(&mut archive, worldgen_dir)?;
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for id in &ids {
        *counts.entry(family(id)).or_default() += 1;
    }
    eprintln!("worldgen: templates per family: {counts:?}");
    ensure!(
        ids.len() == EXPECTED_TEMPLATES,
        "collected {} templates, expected {EXPECTED_TEMPLATES}",
        ids.len()
    );
    let mut families: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut missing = 0;
    for id in &ids {
        let entry = if let Some(root) = read_template(&mut archive, id)? {
            serde_json::to_string(&dense(&root).with_context(|| format!("template {id}"))?)?
        } else {
            missing += 1;
            r#"{"missing":true}"#.to_owned()
        };
        families
            .entry(family(id).to_owned())
            .or_default()
            .insert(id.clone(), entry);
    }
    let dir = worldgen_dir.join(STRUCTURE_TEMPLATE_DIR);
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
    }
    fs::create_dir_all(&dir)?;
    for (name, entries) in &families {
        let lines: Vec<String> = entries
            .iter()
            .map(|(id, entry)| format!("{}:{entry}", Value::String(id.clone())))
            .collect();
        let text = format!("{{\n{}\n}}\n", lines.join(",\n"));
        fs::write(dir.join(format!("{name}.json")), text)?;
    }
    let legacy = worldgen_dir.join("structure_template.json");
    if legacy.exists() {
        fs::remove_file(legacy)?;
    }
    eprintln!(
        "worldgen: {STRUCTURE_TEMPLATE_DIR} ({} entries in {} families, {missing} missing)",
        ids.len(),
        families.len()
    );
    Ok(())
}

/// The family of a template id: the first path segment (`misc` when there is none).
pub fn family(id: &str) -> &str {
    let path = id.split_once(':').map_or(id, |(_, path)| path);
    path.split_once('/').map_or("misc", |(family, _)| family)
}

/// The family files under `worldgen_dir/structure_template/`, sorted by family.
pub fn family_files(worldgen_dir: &Path) -> Result<Vec<(String, PathBuf)>> {
    let dir = worldgen_dir.join(STRUCTURE_TEMPLATE_DIR);
    let mut files = Vec::new();
    for entry in fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "json") {
            let name = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .context("family file name")?
                .to_owned();
            files.push((name, path));
        }
    }
    files.sort();
    Ok(files)
}

/// Counts the entries of every family file, checks each is in its family file and the total
/// against [`EXPECTED_TEMPLATES`].
pub fn check_count(worldgen_dir: &Path) -> Result<usize> {
    let mut total = 0;
    for (name, path) in family_files(worldgen_dir)? {
        let text = fs::read_to_string(&path)?;
        let value: Value =
            serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        let entries = value.as_object().context("family file must be an object")?;
        for id in entries.keys() {
            ensure!(
                family(id) == name,
                "{id} is in the wrong family file {name}"
            );
        }
        total += entries.len();
    }
    ensure!(
        total == EXPECTED_TEMPLATES,
        "{total} structure templates, expected {EXPECTED_TEMPLATES}"
    );
    Ok(total)
}

/// The template `id` from the jar, or `None` when the jar does not hold it.
fn read_template(archive: &mut zip::ZipArchive<fs::File>, id: &str) -> Result<Option<Compound>> {
    let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
    let entry = format!("data/{namespace}/structure/{path}.nbt");
    let mut compressed = Vec::new();
    match archive.by_name(&entry) {
        Ok(mut file) => file.read_to_end(&mut compressed)?,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("reading {entry}")),
    };
    let mut bytes = Vec::new();
    flate2::read::GzDecoder::new(compressed.as_slice()).read_to_end(&mut bytes)?;
    let (_, root) =
        plank_nbt::from_file_bytes(&bytes).with_context(|| format!("decoding {entry}"))?;
    Ok(Some(root))
}

/// Every template id the features, the jigsaw structures and the legacy folders name.
fn collect(
    archive: &mut zip::ZipArchive<fs::File>,
    worldgen_dir: &Path,
) -> Result<BTreeSet<String>> {
    let mut ids = BTreeSet::new();
    let features = crate::extract::read_json(&worldgen_dir.join("feature.json"))?;
    collect_feature_ids(&features, &mut ids)?;

    let pools = crate::extract::read_json(&worldgen_dir.join("template_pool.json"))?;
    let pools = pools.as_object().context("template_pool.json")?;
    let structures = crate::extract::read_json(&worldgen_dir.join("structure.json"))?;
    let structures = structures.as_object().context("structure.json")?;
    let mut queue: VecDeque<String> = VecDeque::new();
    let mut aliases = BTreeSet::new();
    for structure in structures.values() {
        if structure.get("type").and_then(Value::as_str) != Some("minecraft:jigsaw") {
            continue;
        }
        queue.push_back(
            structure
                .get("start_pool")
                .and_then(Value::as_str)
                .context("jigsaw structure without start_pool")?
                .to_owned(),
        );
        if let Some(bindings) = structure.get("pool_aliases") {
            collect_alias_targets(bindings, &mut queue, &mut aliases);
        }
    }
    let mut seen_pools = BTreeSet::new();
    let mut jigsaw_ids = BTreeSet::new();
    let mut to_scan: VecDeque<String> = VecDeque::new();
    loop {
        while let Some(pool) = queue.pop_front() {
            if pool == "minecraft:empty" || !seen_pools.insert(pool.clone()) {
                continue;
            }
            let Some(definition) = pools.get(&pool) else {
                ensure!(
                    aliases.contains(&pool),
                    "pool {pool} is neither defined nor an alias"
                );
                continue;
            };
            if let Some(fallback) = definition.get("fallback").and_then(Value::as_str) {
                queue.push_back(fallback.to_owned());
            }
            let mut locations = Vec::new();
            collect_locations(definition, &mut locations);
            for location in locations {
                if jigsaw_ids.insert(location.clone()) {
                    to_scan.push_back(location);
                }
            }
        }
        let Some(id) = to_scan.pop_front() else {
            break;
        };
        if let Some(root) = read_template(archive, &id)? {
            queue.extend(jigsaw_pools(&root));
        }
    }
    ids.extend(jigsaw_ids);

    let names: Vec<String> = archive
        .file_names()
        .filter_map(|name| name.ok().map(std::borrow::Cow::into_owned))
        .collect();
    for name in names {
        let Some(path) = name
            .strip_prefix("data/minecraft/structure/")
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

/// The dense form of one template (see the module documentation).
fn dense(root: &Compound) -> Result<Value> {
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
                        map.insert(name.to_owned(), Value::String(value.clone()));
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
