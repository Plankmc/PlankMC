//! `cargo xtask extract-data`: run the vanilla data generator and refresh `data/<version>/`.
//!
//! Pipeline:
//! 1. Resolve the version through Mojang's piston-meta manifest, download `server.jar` into
//!    `target/xtask-cache/mojang-<version>/` and verify its SHA-1. The jar is never committed.
//! 2. Run the built-in data generator (`net.minecraft.data.Main --reports --server`) inside an
//!    `eclipse-temurin:25-jre` container.
//! 3. Transform the output into compact, reviewable JSON files under `data/<version>/`, verifying
//!    every assumption the code generator relies on (contiguous ids, state ordering, ...).
//! 4. Copy the English translation subset out of the jar (`lang_en_us.json`, see `lang`).
//! 5. Game data read by the domain crates (item component defaults, recipes, recipe unlocks and
//!    block loot tables), verified and written as minified JSON (see `extract_game`).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};
use indexmap::{IndexMap, IndexSet};
use serde_json::{Value, json};

use crate::util::{self, workspace_root};

const MANIFEST_URL: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const JAVA_IMAGE: &str = "eclipse-temurin:25-jre";

/// Folders of the generated vanilla data pack that are not registries.
const NON_REGISTRY_DIRS: &[&str] = &[
    "advancement",
    "datapacks",
    "function",
    "item_modifier",
    "loot_table",
    "predicate",
    "recipe",
    "structure",
    "tags",
];

pub fn run(version: &str, force: bool) -> Result<()> {
    let dir = ensure_server_jar(version)?;
    let generated = run_generator(&dir, force)?;
    let out = workspace_root().join("data").join(version);
    fs::create_dir_all(&out)?;

    let version_json = read_jar_entry(&dir.join("server.jar"), "version.json")?;
    let version_value: Value = serde_json::from_slice(&version_json)?;
    write_json(&out.join("version.json"), &version_value)?;

    // The English translation subset used to render command feedback (see `lang`).
    let inner = extract_inner_jar(&dir, version)?;
    let en_us: Value = serde_json::from_slice(&read_jar_entry(&inner, crate::lang::JAR_ENTRY)?)?;
    crate::lang::write_subset(&out, &en_us)?;

    let reports = generated.join("reports");
    let packets = read_json(&reports.join("packets.json"))?;
    write_json(&out.join("packets.json"), &packets)?;

    let static_registries = compact_registries(&read_json(&reports.join("registries.json"))?)?;
    write_json(
        &out.join("registries.json"),
        &serde_json::to_value(&static_registries)?,
    )?;

    let blocks = compact_blocks(&read_json(&reports.join("blocks.json"))?)?;
    write_json(&out.join("blocks.json"), &blocks)?;

    let pack = generated.join("data").join("minecraft");
    let dynamic = dynamic_registries(&pack)?;
    let dynamic_json: IndexMap<&String, &Vec<String>> =
        dynamic.iter().map(|(k, v)| (k, &v.entries)).collect();
    write_json(
        &out.join("dynamic_registries.json"),
        &serde_json::to_value(dynamic_json)?,
    )?;

    // Entry data of every synchronized registry, for clients that do not confirm the core
    // pack (vanilla then sends every entry with its data).
    let mut registry_data: IndexMap<&str, IndexMap<String, Value>> = IndexMap::new();
    for name in crate::SYNCED_REGISTRIES {
        let registry = dynamic
            .get(*name)
            .with_context(|| format!("synchronized registry {name} missing from generated data"))?;
        let mut entries = IndexMap::new();
        for (id, path) in &registry.files {
            let mut value = read_json(path)?;
            if *name == "minecraft:worldgen/biome"
                && let Value::Object(map) = &mut value
            {
                map.retain(|k, _| crate::BIOME_NETWORK_FIELDS.contains(&k.as_str()));
            }
            entries.insert(id.clone(), value);
        }
        registry_data.insert(name, entries);
    }
    write_json(
        &out.join("registry_data.json"),
        &serde_json::to_value(registry_data)?,
    )?;

    let dimension_types: IndexMap<String, Value> = dynamic
        .get("minecraft:dimension_type")
        .context("no dimension_type registry in generated data")?
        .files
        .iter()
        .map(|(id, path)| Ok((id.clone(), read_json(path)?)))
        .collect::<Result<_>>()?;
    write_json(
        &out.join("dimension_types.json"),
        &serde_json::to_value(dimension_types)?,
    )?;

    let mut registry_entries: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (name, registry) in &static_registries {
        registry_entries.insert(name.clone(), registry.entries.iter().cloned().collect());
    }
    for (name, registry) in &dynamic {
        registry_entries.insert(name.clone(), registry.entries.iter().cloned().collect());
    }
    let tags = resolve_all_tags(&pack.join("tags"), &registry_entries)?;
    write_json(&out.join("tags.json"), &serde_json::to_value(&tags)?)?;

    let items = &static_registries
        .get("minecraft:item")
        .context("no item registry in registries.json")?
        .entries;
    crate::extract_game::run(&crate::extract_game::Inputs {
        reports: &reports,
        pack: &pack,
        out: &out,
        items,
        registries: &registry_entries,
        tags: &tags,
    })?;

    println!("Extracted vanilla {version} data into {}", out.display());
    println!("Next: cargo xtask codegen");
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Download and generator
// ---------------------------------------------------------------------------------------------

/// Makes sure `server.jar` for `version` is cached and verified. Returns the cache directory.
pub fn ensure_server_jar(version: &str) -> Result<PathBuf> {
    let dir = util::cache_dir(&format!("mojang-{version}"))?;
    let jar = dir.join("server.jar");

    let manifest = util::fetch_json(MANIFEST_URL)?;
    let entry = manifest["versions"]
        .as_array()
        .context("manifest has no versions")?
        .iter()
        .find(|v| v["id"] == version)
        .with_context(|| format!("version {version} not found in the Mojang manifest"))?;
    let meta = util::fetch_json(entry["url"].as_str().context("version url")?)?;
    let server = &meta["downloads"]["server"];
    let url = server["url"].as_str().context("server download url")?;
    let sha1 = server["sha1"].as_str().context("server sha1")?;

    if jar.exists() && util::sha1_file(&jar)? == sha1 {
        return Ok(dir);
    }
    util::download(url, &jar)?;
    let actual = util::sha1_file(&jar)?;
    if actual != sha1 {
        fs::remove_file(&jar)?;
        bail!("server.jar checksum mismatch: expected {sha1}, got {actual}");
    }
    Ok(dir)
}

/// Extracts the real server jar from the bundler jar. Returns its path.
pub fn extract_inner_jar(dir: &Path, version: &str) -> Result<PathBuf> {
    let inner_dir = dir.join("inner");
    fs::create_dir_all(&inner_dir)?;
    let inner = inner_dir.join(format!("server-{version}.jar"));
    if !inner.exists() {
        let bytes = read_jar_entry(
            &dir.join("server.jar"),
            &format!("META-INF/versions/{version}/server-{version}.jar"),
        )?;
        fs::write(&inner, bytes)?;
    }
    Ok(inner)
}

fn read_jar_entry(jar: &Path, name: &str) -> Result<Vec<u8>> {
    let mut archive = zip::ZipArchive::new(fs::File::open(jar)?)?;
    let mut entry = archive
        .by_name(name)
        .with_context(|| format!("{name} not found in {}", jar.display()))?;
    let mut bytes = Vec::new();
    entry.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn run_generator(dir: &Path, force: bool) -> Result<PathBuf> {
    let generated = dir.join("generated");
    if generated.join("reports").join("packets.json").exists() && !force {
        eprintln!("Using cached generator output in {}", generated.display());
        return Ok(generated);
    }
    if generated.exists() {
        fs::remove_dir_all(&generated)?;
    }
    util::run(
        Command::new("docker")
            .args(["run", "--rm", "-v"])
            .arg(util::docker_volume(dir, "/work", false))
            .args(["-w", "/work", JAVA_IMAGE, "java"])
            .arg("-DbundlerMainClass=net.minecraft.data.Main")
            .args([
                "-jar",
                "server.jar",
                "--reports",
                "--server",
                "--output",
                "/work/generated",
            ]),
    )?;
    Ok(generated)
}

// ---------------------------------------------------------------------------------------------
// Transforms
// ---------------------------------------------------------------------------------------------

/// A static (built-in) registry: entries in protocol-id order.
#[derive(serde::Serialize)]
struct StaticRegistry {
    #[serde(skip_serializing_if = "Option::is_none")]
    default: Option<String>,
    entries: Vec<String>,
}

/// `reports/registries.json` → `{registry: {default, entries: [name; protocol id order]}}`.
fn compact_registries(raw: &Value) -> Result<BTreeMap<String, StaticRegistry>> {
    let mut out = BTreeMap::new();
    for (name, registry) in raw.as_object().context("registries.json root")? {
        let entries = registry["entries"]
            .as_object()
            .context("registry entries")?;
        let mut by_id = vec![None; entries.len()];
        for (entry, info) in entries {
            let id = usize::try_from(info["protocol_id"].as_u64().context("protocol_id")?)?;
            let slot = by_id
                .get_mut(id)
                .with_context(|| format!("{name}: protocol id {id} out of range"))?;
            ensure!(slot.is_none(), "{name}: duplicate protocol id {id}");
            *slot = Some(entry.clone());
        }
        let entries = by_id
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .with_context(|| format!("{name}: protocol ids are not contiguous"))?;
        out.insert(
            name.clone(),
            StaticRegistry {
                default: registry["default"].as_str().map(str::to_owned),
                entries,
            },
        );
    }
    Ok(out)
}

/// `reports/blocks.json` → `[{name, first, default, properties: [[name, [values]]]}]` ordered by
/// first state id.
///
/// Verifies that each block's states are contiguous and ordered as the cartesian product of its
/// property values with the *last* property varying fastest, which lets the generated tables
/// compute any state id from property indices instead of listing all states.
fn compact_blocks(raw: &Value) -> Result<Value> {
    let mut blocks = Vec::new();
    for (name, block) in raw.as_object().context("blocks.json root")? {
        let properties: Vec<(String, Vec<String>)> = block
            .get("properties")
            .and_then(Value::as_object)
            .map(|props| {
                props
                    .iter()
                    .map(|(k, v)| {
                        let values = v
                            .as_array()
                            .context("property values")?
                            .iter()
                            .map(|x| x.as_str().map(str::to_owned).context("value"))
                            .collect::<Result<Vec<_>>>()?;
                        Ok((k.clone(), values))
                    })
                    .collect::<Result<Vec<_>>>()
            })
            .transpose()?
            .unwrap_or_default();
        // Vanilla's StateDefinition keeps properties in a map sorted by name and builds the
        // cartesian product in that order; the report lists them in declaration order.
        let mut properties = properties;
        properties.sort_by(|(a, _), (b, _)| a.cmp(b));

        let states = block["states"].as_array().context("states")?;
        let expected: usize = properties.iter().map(|(_, v)| v.len()).product();
        ensure!(
            states.len() == expected,
            "{name}: {} states, expected {expected}",
            states.len()
        );

        let first = states[0]["id"].as_u64().context("state id")?;
        let mut default = None;
        for (index, state) in states.iter().enumerate() {
            let id = state["id"].as_u64().context("state id")?;
            ensure!(
                id == first + index as u64,
                "{name}: state ids are not contiguous"
            );
            if state["default"].as_bool() == Some(true) {
                default = Some(id);
            }
            // Decompose `index` into property value indices, last property fastest.
            let mut rest = index;
            for (prop, values) in properties.iter().rev() {
                let value = &values[rest % values.len()];
                rest /= values.len();
                ensure!(
                    state["properties"][prop].as_str() == Some(value.as_str()),
                    "{name}: state {id} does not follow cartesian ordering on `{prop}`"
                );
            }
        }
        blocks.push(json!({
            "name": name,
            "first": first,
            "default": default.with_context(|| format!("{name}: no default state"))?,
            "properties": properties,
        }));
    }
    blocks.sort_by_key(|b| b["first"].as_u64());
    Ok(Value::Array(blocks))
}

/// A data-driven registry read from the generated vanilla data pack.
struct DynamicRegistry {
    /// Entry ids in vanilla registry order.
    entries: Vec<String>,
    /// Source file of each entry.
    files: IndexMap<String, PathBuf>,
}

/// Lists every data-driven registry in the vanilla data pack with its entries.
fn dynamic_registries(pack: &Path) -> Result<BTreeMap<String, DynamicRegistry>> {
    let mut registries = BTreeMap::new();
    for dir in fs::read_dir(pack)? {
        let dir = dir?;
        let name = dir.file_name().to_string_lossy().into_owned();
        if !dir.file_type()?.is_dir() || NON_REGISTRY_DIRS.contains(&name.as_str()) {
            continue;
        }
        if name == "worldgen" {
            for sub in fs::read_dir(dir.path())? {
                let sub = sub?;
                if sub.file_type()?.is_dir() {
                    let path = format!("worldgen/{}", sub.file_name().to_string_lossy());
                    registries.insert(format!("minecraft:{path}"), read_registry_dir(&sub.path())?);
                }
            }
        } else {
            registries.insert(format!("minecraft:{name}"), read_registry_dir(&dir.path())?);
        }
    }
    Ok(registries)
}

fn read_registry_dir(dir: &Path) -> Result<DynamicRegistry> {
    let mut files = Vec::new();
    collect_json_files(dir, dir, &mut files)?;
    // Vanilla sorts the *resource files* (`<registry>/<entry>.json`) by identifier and assigns
    // ids in that order. Including the `.json` suffix matters: `a-b.json` < `a.json`.
    files.sort_by(|(a, _), (b, _)| {
        vanilla_identifier_order(&format!("{a}.json"), &format!("{b}.json"))
    });
    let entries = files.iter().map(|(id, _)| id.clone()).collect();
    Ok(DynamicRegistry {
        entries,
        files: files.into_iter().collect(),
    })
}

pub(crate) fn collect_json_files(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            collect_json_files(root, &path, out)?;
        } else if path.extension().is_some_and(|e| e == "json") {
            let rel = path.strip_prefix(root)?.with_extension("");
            let rel = rel.to_string_lossy().replace('\\', "/");
            out.push((format!("minecraft:{rel}"), path));
        }
    }
    Ok(())
}

/// Vanilla's `Identifier.compareTo` order: path first, then namespace.
pub(crate) fn vanilla_identifier_order(a: &str, b: &str) -> Ordering {
    let (ns_a, path_a) = a.split_once(':').unwrap_or(("minecraft", a));
    let (ns_b, path_b) = b.split_once(':').unwrap_or(("minecraft", b));
    path_a.cmp(path_b).then_with(|| ns_a.cmp(ns_b))
}

/// Resolves every tag file under `tags/` into flat, ordered, de-duplicated entry lists.
fn resolve_all_tags(
    tags_dir: &Path,
    registries: &BTreeMap<String, BTreeSet<String>>,
) -> Result<BTreeMap<String, BTreeMap<String, Vec<String>>>> {
    let mut out = BTreeMap::new();
    for (registry, entries) in registries {
        let path = registry.strip_prefix("minecraft:").unwrap_or(registry);
        let dir = tags_dir.join(path);
        if !dir.is_dir() {
            continue;
        }
        let mut files = Vec::new();
        collect_json_files(&dir, &dir, &mut files)?;
        let raw: BTreeMap<String, Value> = files
            .into_iter()
            .map(|(id, file)| Ok((id, read_json(&file)?)))
            .collect::<Result<_>>()?;

        let mut resolved = BTreeMap::new();
        for tag in raw.keys() {
            let mut stack = Vec::new();
            let values = resolve_tag(tag, &raw, entries, &mut stack)
                .with_context(|| format!("resolving tag #{tag} of {registry}"))?;
            resolved.insert(tag.clone(), values.into_iter().collect());
        }
        out.insert(registry.clone(), resolved);
    }
    Ok(out)
}

fn resolve_tag(
    tag: &str,
    raw: &BTreeMap<String, Value>,
    entries: &BTreeSet<String>,
    stack: &mut Vec<String>,
) -> Result<IndexSet<String>> {
    ensure!(!stack.iter().any(|t| t == tag), "tag cycle through #{tag}");
    stack.push(tag.to_owned());
    let file = raw
        .get(tag)
        .with_context(|| format!("unknown tag #{tag}"))?;
    let mut out = IndexSet::new();
    for value in file["values"].as_array().context("tag values")? {
        let (id, required) = match value {
            Value::String(id) => (id.as_str(), true),
            Value::Object(obj) => (
                obj.get("id")
                    .and_then(Value::as_str)
                    .context("tag entry id")?,
                obj.get("required").and_then(Value::as_bool).unwrap_or(true),
            ),
            _ => bail!("malformed tag entry {value}"),
        };
        if let Some(reference) = id.strip_prefix('#') {
            if raw.contains_key(reference) {
                out.extend(resolve_tag(reference, raw, entries, stack)?);
            } else {
                ensure!(!required, "missing required tag #{reference}");
            }
        } else if entries.contains(id) {
            out.insert(id.to_owned());
        } else {
            ensure!(!required, "missing required entry {id}");
        }
    }
    stack.pop();
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// JSON helpers
// ---------------------------------------------------------------------------------------------

pub(crate) fn read_json(path: &Path) -> Result<Value> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

/// Writes minified JSON with a trailing newline (large tables read only by code).
pub(crate) fn write_json_minified(path: &Path, value: &Value) -> Result<()> {
    let mut text = serde_json::to_string(value)?;
    text.push('\n');
    util::write_if_changed(path, &text)?;
    Ok(())
}

/// Writes pretty JSON with a trailing newline (stable, reviewable diffs).
fn write_json(path: &Path, value: &Value) -> Result<()> {
    let mut text = serde_json::to_string_pretty(value)?;
    text.push('\n');
    util::write_if_changed(path, &text)?;
    Ok(())
}
