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
//! 6. After the data probe (`probe`), the context number providers the item components name,
//!    read from the server jar's data pack ([`context_providers`], M9b D36).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};
use indexmap::{IndexMap, IndexSet};
use serde_json::{Map, Value, json};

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
    run_datagen(version, force)?;
    transform(version)
}

/// Downloads the server jar (piston-meta, SHA-1 verified) and runs the vanilla data generator,
/// caching its output tree. Returns the cache directory.
///
/// The generator needs Java, which normal builds must not require. On a machine with Docker it
/// runs in an `eclipse-temurin:25-jre` container; elsewhere the cached output is reused, or the
/// standalone Java command (see [`run_generator`]) is run on a machine with Java 25 and its
/// output tree copied into the cache.
pub fn run_datagen(version: &str, force: bool) -> Result<PathBuf> {
    let dir = ensure_server_jar(version)?;
    run_generator(&dir, force)?;
    Ok(dir)
}

/// Transforms the cached generator output and the server jar into `data/<version>/`.
///
/// Pure Rust (no Java, no Docker): reads the generator output tree and the jar from the cache
/// directory and writes the compact, verified JSON files `cargo xtask codegen` consumes.
pub fn transform(version: &str) -> Result<()> {
    let dir = util::cache_dir(&format!("mojang-{version}"))?;
    ensure!(
        dir.join("server.jar").exists(),
        "no cached server.jar in {}: run `cargo xtask datagen` first",
        dir.display()
    );
    let generated = dir.join("generated");
    ensure!(
        generated.join("reports").join("packets.json").exists(),
        "no cached generator output in {}: run `cargo xtask datagen` first",
        generated.display()
    );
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

    // The data-driven worldgen registries the noise world generation layers consume (M12),
    // and the structure templates configured features place.
    worldgen(&dynamic, &out)?;
    enchantment_providers(&dynamic, &out)?;
    crate::templates::write(&inner, &out.join("worldgen"))?;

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
    // The generator needs Java; run it in Docker where available. Without Docker the cached
    // output must already exist (checked above) or be produced by the standalone Java command
    // run in the cache directory and copied over `generated`.
    if !docker_available() {
        bail!(
            "Docker is not available and {} has no cached generator output; run the datagen \
             step on a machine with Java 25 (`java -DbundlerMainClass=net.minecraft.data.Main \
             -jar server.jar --reports --server --output <out>`) and copy the output tree to {}",
            dir.display(),
            generated.display()
        );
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

/// Whether the `docker` CLI is available on this machine.
fn docker_available() -> bool {
    Command::new("docker")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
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

/// The committed enchantment-provider file.
pub const ENCHANTMENT_PROVIDERS_FILE: &str = "enchantment_providers.json";

/// Writes `enchantment_providers.json` from the generated vanilla data pack: every
/// `enchantment_provider` entry, values unchanged, in vanilla registry order (verified against
/// `dynamic_registries.json`). The raid and mob-spawn call sites consume them; the item is
/// enchanted by Plank's own `plank_game::enchant::provider`.
fn enchantment_providers(dynamic: &BTreeMap<String, DynamicRegistry>, out: &Path) -> Result<()> {
    let registry = dynamic
        .get("minecraft:enchantment_provider")
        .context("no enchantment_provider registry in generated data")?;
    let mut document = Map::new();
    for (id, path) in &registry.files {
        document.insert(id.clone(), read_json(path)?);
    }
    write_json(
        &out.join(ENCHANTMENT_PROVIDERS_FILE),
        &Value::Object(document),
    )?;
    Ok(())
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
// Context number providers (M9b, D36)
// ---------------------------------------------------------------------------------------------

/// The committed provider file.
pub const PROVIDERS_FILE: &str = "context_providers.json";

/// Data-pack folders of the two provider registries, with the item component fields that refer
/// to them (`(component, field)`).
const PROVIDER_REGISTRIES: [(&str, &[(&str, &str)]); 2] = [
    (
        "context_int_provider",
        &[
            ("minecraft:compostable", "layers"),
            ("minecraft:cooking_fuel", "burn_time"),
            ("minecraft:brewing_fuel", "uses"),
        ],
    ),
    (
        "context_float_provider",
        &[
            ("minecraft:cooking_fuel", "speed_multiplier"),
            ("minecraft:brewing_fuel", "speed_multiplier"),
        ],
    ),
];

/// The provider types Plank's evaluator implements (`plank_game::providers`); any other type
/// fails the extraction, so a new version cannot slip in an unsupported one.
const PROVIDER_TYPES: [&str; 5] = [
    "minecraft:constant",
    "minecraft:div",
    "minecraft:conditional",
    "minecraft:number_dispatcher",
    "minecraft:weighted_list",
];

/// The predicate types the evaluator implements.
const PREDICATE_TYPES: [&str; 1] = ["minecraft:match_block"];

/// Writes `context_providers.json` from the server jar's built-in data pack (the generator
/// writes the same files): every `context_int_provider` and `context_float_provider` entry,
/// values unchanged, and the `predicate` entries they refer to by id (the tool predicates that
/// only loot tables use stay in `loot_blocks.json`). Verified: the entries equal
/// `dynamic_registries.json`; every provider and predicate has a type the evaluator knows;
/// every reference resolves, and so does every provider id the item components name.
pub fn context_providers(inner_jar: &Path, out: &Path) -> Result<()> {
    let mut archive = zip::ZipArchive::new(fs::File::open(inner_jar)?)?;
    let mut files: BTreeMap<String, Vec<(String, Value)>> = BTreeMap::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let name = entry.name()?.into_owned();
        let Some(rest) = name.strip_prefix("data/minecraft/") else {
            continue;
        };
        let Some((folder, path)) = rest.split_once('/') else {
            continue;
        };
        let wanted = folder == "predicate" || PROVIDER_REGISTRIES.iter().any(|r| r.0 == folder);
        let Some(id) = path.strip_suffix(".json").filter(|_| wanted) else {
            continue;
        };
        let (folder, id) = (folder.to_owned(), format!("minecraft:{id}"));
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes)?;
        let value: Value =
            serde_json::from_slice(&bytes).with_context(|| format!("parsing {folder} {id}"))?;
        files.entry(folder).or_default().push((id, value));
    }
    for list in files.values_mut() {
        list.sort_by(|(a, _), (b, _)| {
            vanilla_identifier_order(&format!("{a}.json"), &format!("{b}.json"))
        });
    }

    let dynamic = read_json(&out.join("dynamic_registries.json"))?;
    let components = read_json(&out.join("item_components.json"))?;
    let predicates: IndexMap<String, Value> = files
        .remove("predicate")
        .unwrap_or_default()
        .into_iter()
        .collect();
    let mut document = Map::new();
    let mut referenced = BTreeSet::new();
    let mut registries: BTreeMap<&str, IndexMap<String, Value>> = BTreeMap::new();
    for (folder, _) in PROVIDER_REGISTRIES {
        let entries: IndexMap<String, Value> = files
            .remove(folder)
            .unwrap_or_default()
            .into_iter()
            .collect();
        let expected: Vec<&str> = dynamic[format!("minecraft:{folder}")]
            .as_array()
            .with_context(|| format!("minecraft:{folder} missing from dynamic_registries.json"))?
            .iter()
            .map(|v| v.as_str().context("registry entry"))
            .collect::<Result<_>>()?;
        ensure!(
            entries
                .keys()
                .map(String::as_str)
                .eq(expected.iter().copied()),
            "{folder}: the jar's entries differ from dynamic_registries.json"
        );
        registries.insert(folder, entries);
    }
    for (folder, fields) in PROVIDER_REGISTRIES {
        let entries = &registries[folder];
        for (id, value) in entries {
            check_provider(value, entries, &mut referenced)
                .with_context(|| format!("{folder} {id}"))?;
        }
        check_component_references(&components, folder, fields, entries)?;
        document.insert(
            folder.to_owned(),
            Value::Object(entries.clone().into_iter().collect()),
        );
    }
    let mut used = Map::new();
    for id in &referenced {
        let predicate = predicates
            .get(id)
            .with_context(|| format!("unknown predicate {id}"))?;
        check_predicate(predicate).with_context(|| format!("predicate {id}"))?;
        used.insert(id.clone(), predicate.clone());
    }
    document.insert("predicate".to_owned(), Value::Object(used));
    write_json(&out.join(PROVIDERS_FILE), &Value::Object(document))?;
    eprintln!(
        "context providers: {} int, {} float, {} referenced predicates",
        registries["context_int_provider"].len(),
        registries["context_float_provider"].len(),
        referenced.len()
    );
    Ok(())
}

/// Checks that every item component field naming a provider of `folder` names an entry of it.
fn check_component_references(
    components: &Value,
    folder: &str,
    fields: &[(&str, &str)],
    entries: &IndexMap<String, Value>,
) -> Result<()> {
    for (item, item_components) in components["items"]
        .as_object()
        .context("item_components.json items")?
    {
        for (component, field) in fields {
            let Some(reference) = item_components.get(*component).map(|c| &c[*field]) else {
                continue;
            };
            // A plain number is a constant; a string names an entry.
            if let Some(id) = reference.as_str() {
                ensure!(
                    entries.contains_key(id),
                    "{item}: {component}.{field} names unknown {folder} {id}"
                );
            } else {
                ensure!(reference.is_number(), "{item}: {component}.{field}");
            }
        }
    }
    Ok(())
}

/// Checks one provider (and the providers inside it): a number, a reference to an entry of the
/// same registry, or an object of a known type. Predicate references go to `predicates`.
fn check_provider(
    value: &Value,
    entries: &IndexMap<String, Value>,
    predicates: &mut BTreeSet<String>,
) -> Result<()> {
    let object = match value {
        Value::Number(_) => return Ok(()),
        Value::String(id) => {
            ensure!(entries.contains_key(id), "unknown provider {id}");
            return Ok(());
        }
        Value::Object(object) => object,
        other => bail!("unexpected provider {other}"),
    };
    let kind = object["type"].as_str().context("provider without a type")?;
    ensure!(
        PROVIDER_TYPES.contains(&kind),
        "provider type {kind} is not implemented by plank_game::providers"
    );
    match kind {
        "minecraft:constant" => ensure!(object["value"].is_number(), "constant without a value"),
        "minecraft:div" => {
            check_provider(&object["left"], entries, predicates)?;
            check_provider(&object["right"], entries, predicates)?;
        }
        "minecraft:conditional" => {
            check_condition(&object["condition"], predicates)?;
            check_provider(&object["on_true"], entries, predicates)?;
            if let Some(on_false) = object.get("on_false") {
                check_provider(on_false, entries, predicates)?;
            }
        }
        "minecraft:number_dispatcher" => {
            for case in object["cases"].as_array().context("cases")? {
                check_condition(&case["condition"], predicates)?;
                check_provider(&case["value"], entries, predicates)?;
            }
            if let Some(default) = object.get("default") {
                check_provider(default, entries, predicates)?;
            }
        }
        _ => {
            let distribution = object["distribution"].as_array().context("distribution")?;
            ensure!(!distribution.is_empty(), "empty weighted list");
            for entry in distribution {
                ensure!(
                    entry["weight"].as_u64().is_some_and(|w| w > 0),
                    "weight must be a positive integer"
                );
                check_provider(&entry["data"], entries, predicates)?;
            }
        }
    }
    Ok(())
}

/// Checks a provider's condition: a predicate id (collected) or an inline predicate.
fn check_condition(value: &Value, predicates: &mut BTreeSet<String>) -> Result<()> {
    match value {
        Value::String(id) => {
            predicates.insert(id.clone());
            Ok(())
        }
        inline => check_predicate(inline),
    }
}

/// Checks one inline predicate: a known type with its fields.
fn check_predicate(value: &Value) -> Result<()> {
    let kind = value["type"].as_str().context("predicate without a type")?;
    ensure!(
        PREDICATE_TYPES.contains(&kind),
        "predicate type {kind} is not implemented by plank_game::providers"
    );
    let object = value.as_object().context("predicate")?;
    for key in object.keys() {
        ensure!(
            ["type", "blocks", "state"].contains(&key.as_str()),
            "match_block field {key} is not implemented"
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Worldgen data (M12, layer 1)
// ---------------------------------------------------------------------------------------------

/// The data-driven worldgen registries the noise world generation layers consume, as
/// `(registry name, file stem, generated table name)`. The brief's list: noise settings,
/// density functions, noises, multi-noise biome parameters, surface rules (and their
/// conditions), carvers, configured/placed features, structures, structure sets and template
/// pools. Each registry is written to `data/<version>/worldgen/<stem>.json` as an ordered map
/// `{id: entry}` with entries in vanilla registry order and values unchanged.
pub const WORLDGEN_REGISTRIES: &[(&str, &str, &str)] = &[
    (
        "minecraft:worldgen/noise_settings",
        "noise_settings",
        "NOISE_SETTINGS",
    ),
    (
        "minecraft:worldgen/density_function",
        "density_function",
        "DENSITY_FUNCTIONS",
    ),
    ("minecraft:worldgen/noise", "noise", "NOISES"),
    (
        "minecraft:worldgen/multi_noise_biome_source_parameter_list",
        "multi_noise_biome_source_parameter_list",
        "MULTI_NOISE_BIOME_SOURCE_PARAMETER_LISTS",
    ),
    (
        "minecraft:worldgen/material_rule",
        "material_rule",
        "MATERIAL_RULES",
    ),
    (
        "minecraft:worldgen/material_condition",
        "material_condition",
        "MATERIAL_CONDITIONS",
    ),
    ("minecraft:worldgen/carver", "carver", "CARVERS"),
    ("minecraft:worldgen/feature", "feature", "FEATURES"),
    (
        "minecraft:worldgen/placed_feature",
        "placed_feature",
        "PLACED_FEATURES",
    ),
    (
        "minecraft:worldgen/processor_list",
        "processor_list",
        "PROCESSOR_LISTS",
    ),
    ("minecraft:worldgen/structure", "structure", "STRUCTURES"),
    (
        "minecraft:worldgen/structure_set",
        "structure_set",
        "STRUCTURE_SETS",
    ),
    (
        "minecraft:worldgen/template_pool",
        "template_pool",
        "TEMPLATE_POOLS",
    ),
];

/// Bootstrap-only biome generation settings derived from the full biome registry entries.
pub const BIOME_GENERATION_SETTINGS: (&str, &str) =
    ("biome_generation_settings", "BIOME_GENERATION_SETTINGS");

/// Writes every worldgen registry in [`WORLDGEN_REGISTRIES`] and the bootstrap-only biome
/// generation settings into `data/<version>/worldgen/`.
///
/// The entries come from `dynamic` (the same generator output `dynamic_registries.json` lists),
/// so their ids and order match that file; each value is the data pack's JSON, unchanged. The
/// files are committed facts only, never interpreted here (that is the later layers' job).
fn worldgen(dynamic: &BTreeMap<String, DynamicRegistry>, out: &Path) -> Result<()> {
    let worldgen_dir = out.join("worldgen");
    fs::create_dir_all(&worldgen_dir)?;
    for (registry, file, _) in WORLDGEN_REGISTRIES {
        let registry = dynamic
            .get(*registry)
            .with_context(|| format!("worldgen registry {registry} missing from generated data"))?;
        let mut entries = IndexMap::new();
        for (id, path) in &registry.files {
            entries.insert(id.clone(), read_json(path)?);
        }
        write_json(
            &worldgen_dir.join(format!("{file}.json")),
            &serde_json::to_value(entries)?,
        )?;
        eprintln!("worldgen: {file} ({} entries)", registry.entries.len());
    }
    let biomes = dynamic
        .get("minecraft:worldgen/biome")
        .context("worldgen biome registry missing from generated data")?;
    let mut generation_settings = IndexMap::new();
    for (id, path) in &biomes.files {
        let biome = read_json(path)?;
        let biome = biome
            .as_object()
            .with_context(|| format!("biome {id} must be an object"))?;
        // A single carver may be written as a plain string (the nether biomes do).
        let carvers = match biome.get("carvers") {
            Some(Value::String(carver)) => Value::Array(vec![Value::String(carver.clone())]),
            Some(list) => list.clone(),
            None => bail!("biome {id} has no carvers"),
        };
        ensure!(carvers.is_array(), "biome {id} carvers must be an array");
        let features = biome
            .get("features")
            .with_context(|| format!("biome {id} has no features"))?;
        ensure!(
            features
                .as_array()
                .is_some_and(|steps| steps.iter().all(Value::is_array)),
            "biome {id} features must be an array of arrays"
        );
        generation_settings.insert(
            id.clone(),
            serde_json::json!({
                "carvers": carvers,
                "features": features,
            }),
        );
    }
    write_json(
        &worldgen_dir.join(format!("{}.json", BIOME_GENERATION_SETTINGS.0)),
        &serde_json::to_value(&generation_settings)?,
    )?;
    eprintln!(
        "worldgen: {} ({} entries)",
        BIOME_GENERATION_SETTINGS.0,
        generation_settings.len()
    );
    Ok(())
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
