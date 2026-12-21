//! The data-driven registry data of the official server jar, read at startup.
//!
//! One pass over the inner server jar collects, per registry folder under
//! `data/minecraft/` (the built-in data pack only; the shipped experimental packs under
//! `data/minecraft/datapacks/` are ignored, as they are not part of the built-in pack),
//! the entry identifiers in vanilla registry order. For every synchronized registry (the
//! send order is hand-kept code in `plank_data::registry`) the entry JSON is read as well,
//! with the biome entries reduced to the fields the network codec sends. The dimension
//! types' kept fields are read from the same files. The same pass reads the context
//! number providers, the enchantment providers and the predicates the context providers
//! name by id. The same pass reads the villager trades and trade sets, whose pools name
//! trades by the resolved `minecraft:villager_trade` tags. It also reads the tag files under
//! `data/minecraft/tags/` and resolves them
//! here, because resolution needs the entry lists collected in this pass: nested tags are
//! expanded in file order, entries are de-duplicated, an unknown entry or tag that is not
//! required is skipped, a required one fails, and a tag cycle fails. The resolved tags of
//! the synchronized and built-in registries become the network tags (entry names turned
//! into network ids), the structure tags become indices into the structure table, and the
//! remaining registries keep their resolved entry names. Everything else (recipes, loot,
//! world generation, ...) is another loader's concern.
//!
//! Vanilla orders the files of a registry by identifier with the `.json` suffix included
//! (path first, then namespace), and assigns network ids in that order; the loader sorts
//! the same way.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::Read;

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

use crate::cache::Assets;

/// The folder of the built-in data pack in the inner server jar.
const DATA_DIR: &str = "data/minecraft/";

/// Folders of the built-in data pack that are not registries.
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

/// Fields of a biome that the network codec sends (generation settings such as features
/// and spawners stay on the server); the remaining fields of the jar's biome files are
/// dropped from the synchronized copy.
const BIOME_NETWORK_FIELDS: &[&str] = &[
    "has_precipitation",
    "temperature",
    "temperature_modifier",
    "downfall",
    "attributes",
    "effects",
];

/// What one pass over a release's server jar yields for the registry data.
#[derive(Debug)]
pub struct LoadedRegistries {
    /// Every data-driven registry of the release, `(registry, entry ids in vanilla
    /// registry order)`, registries sorted by name.
    pub dynamic: Vec<(String, Vec<String>)>,
    /// The synchronized registries in send order: `(registry, [(entry, JSON)])` with the
    /// JSON minified and the biome entries reduced to their network fields.
    pub synced: Vec<(String, Vec<(String, String)>)>,
    /// The dimension types' kept fields, in registry order.
    pub dimension_types: Vec<plank_data::dimension::DimensionTypeData>,
    /// The context number providers, the predicates they name and the enchantment
    /// providers, each `(id, minified JSON)` sorted by id.
    pub providers: LoadedProviders,
    /// The resolved tags of the release: network tags, structure tags and the remaining
    /// registries' resolved tags by entry name.
    pub tags: plank_data::tags::TagsData,
    /// The villager trades and trade sets of the release, each `(id, minified JSON)`
    /// sorted by id.
    pub trades: LoadedTrades,
}

/// The villager trade registries read from one release's server jar in the same pass as
/// the registry data.
#[derive(Debug)]
pub struct LoadedTrades {
    /// `minecraft:villager_trade` entries.
    pub trades: Vec<(String, String)>,
    /// `minecraft:trade_set` entries.
    pub trade_sets: Vec<(String, String)>,
}

/// The provider registries read from one release's server jar in the same pass as the
/// registry data.
#[derive(Debug)]
pub struct LoadedProviders {
    /// `minecraft:context_int_provider` entries.
    pub int_providers: Vec<(String, String)>,
    /// `minecraft:context_float_provider` entries.
    pub float_providers: Vec<(String, String)>,
    /// The `minecraft:predicate` entries the context providers name by id.
    pub predicates: Vec<(String, String)>,
    /// `minecraft:enchantment_provider` entries.
    pub enchantment_providers: Vec<(String, String)>,
}

/// Which provider registry one jar entry belongs to.
#[derive(Clone, Copy)]
enum ProviderRow {
    Int,
    Float,
    Enchantment,
}

impl Assets {
    /// Reads the registry data of this release from the inner server jar in one pass.
    pub fn registry_data(&self) -> Result<LoadedRegistries> {
        let version = plank_data::GameVersion::parse(self.version().id)
            .with_context(|| format!("{} is not a supported release", self.version().id))?;
        let synced_names: Vec<&'static str> =
            plank_data::registry::synced_registry_names(version).collect();
        let synced_set: std::collections::HashSet<&'static str> =
            synced_names.iter().copied().collect();

        let file = fs::File::open(self.server_jar())
            .with_context(|| format!("opening {}", self.server_jar().display()))?;
        let mut archive = zip::ZipArchive::new(file)
            .with_context(|| format!("reading {}", self.server_jar().display()))?;

        let mut dynamic: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut synced: HashMap<String, Vec<(String, String)>> = HashMap::new();
        let mut dimension_types: Vec<plank_data::dimension::DimensionTypeData> = Vec::new();
        let mut int_values: Vec<(String, Value)> = Vec::new();
        let mut float_values: Vec<(String, Value)> = Vec::new();
        let mut enchantment_providers: Vec<(String, String)> = Vec::new();
        let mut all_predicates: Vec<(String, String)> = Vec::new();
        let mut tag_files: Vec<(String, Value)> = Vec::new();
        let (mut trades, mut trade_sets) = (Vec::new(), Vec::new());

        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).with_context(|| {
                format!("reading entry {index} of {}", self.server_jar().display())
            })?;
            let name = entry.name()?.into_owned();
            if let Some(path) = tag_file_path(&name) {
                let value = read_value(&mut entry, &name)?;
                drop(entry);
                tag_files.push((path, value));
                continue;
            }
            if let Some(id) = predicate_id(&name) {
                let value = read_value(&mut entry, &name)?;
                drop(entry);
                all_predicates.push((id, minified(&value, &name)?));
                continue;
            }
            let Some((registry, id)) = classify(&name) else {
                continue;
            };
            dynamic
                .entry(registry.clone())
                .or_default()
                .push(id.clone());
            let provider_row = match registry.as_str() {
                "minecraft:context_int_provider" => Some(ProviderRow::Int),
                "minecraft:context_float_provider" => Some(ProviderRow::Float),
                "minecraft:enchantment_provider" => Some(ProviderRow::Enchantment),
                _ => None,
            };
            // Villager trades and trade sets keep their whole entry JSON here (the
            // experimental packs never reach this branch: `classify` skips them).
            if let Some(values) = trade_values_for(&registry, &mut trades, &mut trade_sets) {
                read_trade_entry(&mut entry, &name, id, values)?;
                continue;
            }
            if !synced_set.contains(registry.as_str()) && provider_row.is_none() {
                continue;
            }
            let mut value = read_value(&mut entry, &name)?;
            drop(entry);
            if let Some(row) = provider_row {
                match row {
                    ProviderRow::Int => int_values.push((id, value)),
                    ProviderRow::Float => float_values.push((id, value)),
                    ProviderRow::Enchantment => {
                        enchantment_providers.push((id, minified(&value, &name)?));
                    }
                }
                continue;
            }
            if registry == "minecraft:worldgen/biome" {
                retain_biome_fields(&mut value);
            }
            if registry == "minecraft:dimension_type" {
                dimension_types.push(dimension_fields(&id, &value)?);
            }
            let json = minified(&value, &name)?;
            synced.entry(registry).or_default().push((id, json));
        }
        let providers = finish_providers(
            int_values,
            float_values,
            enchantment_providers,
            all_predicates,
        )?;
        let trades = finish_trades(trades, trade_sets, &dynamic)?;

        for entries in dynamic.values_mut() {
            entries.sort_by(|a, b| vanilla_order(&format!("{a}.json"), &format!("{b}.json")));
        }
        dimension_types.sort_by_key(|data| format!("{}.json", data.name));

        let synced_out = finish_synced(synced_names, &mut synced, &dynamic)?;
        let tags = finish_tags(version, &dynamic, &synced_out, tag_files)?;

        Ok(LoadedRegistries {
            dynamic: dynamic.into_iter().collect(),
            synced: synced_out,
            dimension_types,
            providers,
            tags,
            trades,
        })
    }
}

/// The registry and entry identifier of one jar entry of the built-in data pack, or `None`
/// when the entry belongs to no data-driven registry (another pack, a non-registry folder,
/// or not a JSON file).
fn classify(entry_name: &str) -> Option<(String, String)> {
    let rest = entry_name.strip_prefix(DATA_DIR)?;
    let (first, remainder) = rest.split_once('/')?;
    if NON_REGISTRY_DIRS.contains(&first) {
        return None;
    }
    let (registry, path) = if first == "worldgen" {
        let (sub, path) = remainder.split_once('/')?;
        (format!("minecraft:worldgen/{sub}"), path)
    } else {
        (format!("minecraft:{first}"), remainder)
    };
    let id_path = path.strip_suffix(".json")?;
    Some((registry, format!("minecraft:{id_path}")))
}

/// The collected entries of one villager trade registry, when `registry` is one.
fn trade_values_for<'a>(
    registry: &str,
    trades: &'a mut Vec<(String, String)>,
    trade_sets: &'a mut Vec<(String, String)>,
) -> Option<&'a mut Vec<(String, String)>> {
    match registry {
        "minecraft:villager_trade" => Some(trades),
        "minecraft:trade_set" => Some(trade_sets),
        _ => None,
    }
}

/// Reads one villager trade entry and keeps its minified JSON.
fn read_trade_entry(
    entry: &mut impl Read,
    name: &str,
    id: String,
    values: &mut Vec<(String, String)>,
) -> Result<()> {
    let value = read_value(entry, name)?;
    values.push((id, minified(&value, name)?));
    Ok(())
}

/// Vanilla's identifier order: path first, then namespace.
fn vanilla_order(a: &str, b: &str) -> Ordering {
    let (ns_a, path_a) = a.split_once(':').unwrap_or(("minecraft", a));
    let (ns_b, path_b) = b.split_once(':').unwrap_or(("minecraft", b));
    path_a.cmp(path_b).then_with(|| ns_a.cmp(ns_b))
}

/// The predicate identifier of one jar entry of the built-in data pack's `predicate`
/// folder, or `None` for every other entry (the experimental packs under `datapacks/`
/// included, whose paths do not start with that folder).
fn predicate_id(entry_name: &str) -> Option<String> {
    let rest = entry_name.strip_prefix("data/minecraft/predicate/")?;
    let id_path = rest.strip_suffix(".json")?;
    Some(format!("minecraft:{id_path}"))
}

/// The path of one tag file of the built-in data pack relative to its `tags` folder,
/// without the `.json` suffix (e.g. `worldgen/biome/is_ocean`), or `None` for every other
/// entry (the experimental packs under `datapacks/` included).
fn tag_file_path(entry_name: &str) -> Option<String> {
    let rest = entry_name.strip_prefix("data/minecraft/tags/")?;
    let path = rest.strip_suffix(".json")?;
    Some(path.to_owned())
}

/// Entry sets per registry: the static lists this version ships with, then the dynamic
/// lists collected from the jar (a dynamic list replaces a static one of the same name,
/// though no registry is both).
fn tag_entry_sets(
    version: plank_data::GameVersion,
    dynamic: &BTreeMap<String, Vec<String>>,
) -> BTreeMap<String, BTreeSet<String>> {
    let mut entries: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for registry in plank_data::registry::STATIC_REGISTRIES {
        if let Some(found) = plank_data::registry::static_registry_for(version, registry.name) {
            entries.insert(
                found.name.to_owned(),
                found
                    .entries
                    .iter()
                    .map(|entry| (*entry).to_owned())
                    .collect(),
            );
        }
    }
    for (name, ids) in dynamic {
        entries.insert(name.clone(), ids.iter().cloned().collect());
    }
    entries
}

/// Assigns the collected tag files to their registries: a file belongs to the registry
/// whose folder path is the longest prefix of the file's path. Files of no known registry
/// are ignored, as they were when only the known registries' tag folders were read.
fn tag_files_by_registry(
    entries: &BTreeMap<String, BTreeSet<String>>,
    tag_files: Vec<(String, Value)>,
) -> BTreeMap<String, BTreeMap<String, Value>> {
    let mut paths: Vec<(String, String)> = entries
        .keys()
        .map(|registry| {
            (
                registry
                    .strip_prefix("minecraft:")
                    .unwrap_or(registry)
                    .to_owned(),
                registry.clone(),
            )
        })
        .collect();
    paths.sort_by_key(|(path, _)| std::cmp::Reverse(path.len()));
    let mut raw: BTreeMap<String, BTreeMap<String, Value>> = BTreeMap::new();
    for (path, value) in tag_files {
        let Some(found) = paths.iter().find(|(folder, _)| {
            path.strip_prefix(folder.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
        }) else {
            continue;
        };
        let tag_path = &path[found.0.len() + 1..];
        raw.entry(found.1.clone())
            .or_default()
            .insert(format!("minecraft:{tag_path}"), value);
    }
    raw
}

/// Resolves every tag of every registry into flat, ordered, de-duplicated entry lists.
fn resolve_all_tags(
    raw: &BTreeMap<String, BTreeMap<String, Value>>,
    entries: &BTreeMap<String, BTreeSet<String>>,
) -> Result<BTreeMap<String, BTreeMap<String, Vec<String>>>> {
    let mut out = BTreeMap::new();
    for (registry, tags) in raw {
        let registry_entries = entries
            .get(registry)
            .with_context(|| format!("registry {registry} missing from the entry lists"))?;
        let mut cache: HashMap<String, Vec<String>> = HashMap::new();
        let mut resolved = BTreeMap::new();
        for tag in tags.keys() {
            let mut stack = Vec::new();
            let values = resolve_tag(tag, tags, registry_entries, &mut stack, &mut cache)
                .with_context(|| format!("resolving tag #{tag} of {registry}"))?;
            resolved.insert(tag.clone(), values);
        }
        out.insert(registry.clone(), resolved);
    }
    Ok(out)
}

/// Resolves one tag: its file's values in order, nested tags expanded where they appear,
/// the first occurrence of each entry kept. A tag already fully resolved is served from
/// the cache (resolving it again would give the same list); a tag on the current stack is
/// a cycle. An unknown entry or nested tag fails unless it is not required.
fn resolve_tag(
    tag: &str,
    raw: &BTreeMap<String, Value>,
    entries: &BTreeSet<String>,
    stack: &mut Vec<String>,
    cache: &mut HashMap<String, Vec<String>>,
) -> Result<Vec<String>> {
    ensure!(!stack.iter().any(|t| t == tag), "tag cycle through #{tag}");
    if let Some(done) = cache.get(tag) {
        return Ok(done.clone());
    }
    stack.push(tag.to_owned());
    let file = raw
        .get(tag)
        .with_context(|| format!("unknown tag #{tag}"))?;
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for value in file["values"].as_array().context("tag values")? {
        let (id, required) = match value {
            Value::String(id) => (id.as_str(), true),
            Value::Object(object) => (
                object
                    .get("id")
                    .and_then(Value::as_str)
                    .context("tag entry id")?,
                object
                    .get("required")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
            ),
            _ => bail!("malformed tag entry {value}"),
        };
        if let Some(reference) = id.strip_prefix('#') {
            if raw.contains_key(reference) {
                for entry in resolve_tag(reference, raw, entries, stack, cache)? {
                    if seen.insert(entry.clone()) {
                        out.push(entry);
                    }
                }
            } else {
                ensure!(!required, "missing required tag #{reference}");
            }
        } else if entries.contains(id) {
            if seen.insert(id.to_owned()) {
                out.push(id.to_owned());
            }
        } else {
            ensure!(!required, "missing required entry {id}");
        }
    }
    stack.pop();
    cache.insert(tag.to_owned(), out.clone());
    Ok(out)
}

/// Network ids per registry: the static lists in id order, then the synchronized lists
/// (their ids are the network ids the running server assigns, in send order entries).
fn tag_id_maps(
    version: plank_data::GameVersion,
    synced: &SyncedEntries,
) -> HashMap<String, HashMap<String, u32>> {
    let numbered = |entries: Vec<String>| -> HashMap<String, u32> {
        entries
            .into_iter()
            .enumerate()
            .filter_map(|(index, entry)| Some((entry, u32::try_from(index).ok()?)))
            .collect()
    };
    let mut ids: HashMap<String, HashMap<String, u32>> = HashMap::new();
    for registry in plank_data::registry::STATIC_REGISTRIES {
        if let Some(found) = plank_data::registry::static_registry_for(version, registry.name) {
            ids.insert(
                found.name.to_owned(),
                numbered(
                    found
                        .entries
                        .iter()
                        .map(|entry| (*entry).to_owned())
                        .collect(),
                ),
            );
        }
    }
    for (name, entries) in synced {
        ids.insert(
            name.clone(),
            numbered(entries.iter().map(|(id, _)| id.clone()).collect()),
        );
    }
    ids
}

/// The structure table's entry ids: positions in the table's registry order (vanilla
/// identifier order, `.json` suffix included).
fn structure_id_map(version: plank_data::GameVersion) -> HashMap<String, u32> {
    let mut names: Vec<&str> = plank_data::worldgen::tables(version)
        .structures
        .iter()
        .map(|(id, _)| *id)
        .collect();
    names.sort_by(|a, b| vanilla_order(&format!("{a}.json"), &format!("{b}.json")));
    names
        .into_iter()
        .enumerate()
        .filter_map(|(index, entry)| Some((entry.to_owned(), u32::try_from(index).ok()?)))
        .collect()
}

/// Turns the resolved tags into network tags, structure tags and the remaining registries'
/// named tags.
fn finish_tags(
    version: plank_data::GameVersion,
    dynamic: &BTreeMap<String, Vec<String>>,
    synced: &SyncedEntries,
    tag_files: Vec<(String, Value)>,
) -> Result<plank_data::tags::TagsData> {
    ensure!(!tag_files.is_empty(), "no tags in the server jar");
    let entries = tag_entry_sets(version, dynamic);
    let raw = tag_files_by_registry(&entries, tag_files);
    let resolved = resolve_all_tags(&raw, &entries)?;
    let ids = tag_id_maps(version, synced);
    let structures = structure_id_map(version);
    let mut tags = plank_data::tags::TagsData {
        network: Vec::new(),
        structure: Vec::new(),
        other: Vec::new(),
    };
    for (registry, registry_tags) in &resolved {
        if registry == "minecraft:worldgen/structure" {
            for (tag, entries) in registry_tags {
                let mut resolved_ids = Vec::with_capacity(entries.len());
                for entry in entries {
                    resolved_ids.push(
                        structures.get(entry).copied().with_context(|| {
                            format!("structure tag {tag}: unknown entry {entry}")
                        })?,
                    );
                }
                tags.structure.push(plank_data::tags::TagData {
                    name: tag.clone(),
                    ids: resolved_ids,
                });
            }
        } else if let Some(entry_ids) = ids.get(registry) {
            let mut converted = Vec::with_capacity(registry_tags.len());
            for (tag, entries) in registry_tags {
                let mut resolved_ids = Vec::with_capacity(entries.len());
                for entry in entries {
                    resolved_ids.push(
                        entry_ids.get(entry).copied().with_context(|| {
                            format!("{registry} tag {tag}: unknown entry {entry}")
                        })?,
                    );
                }
                converted.push(plank_data::tags::TagData {
                    name: tag.clone(),
                    ids: resolved_ids,
                });
            }
            tags.network.push(plank_data::tags::RegistryTagsData {
                registry: registry.clone(),
                tags: converted,
            });
        } else {
            tags.other.push(plank_data::tags::RegistryNamedTagsData {
                registry: registry.clone(),
                tags: registry_tags
                    .iter()
                    .map(|(tag, entries)| plank_data::tags::NamedTagData {
                        name: tag.clone(),
                        entries: entries.clone(),
                    })
                    .collect(),
            });
        }
    }
    Ok(tags)
}

/// Reads and parses the JSON of one jar entry.
fn read_value(entry: &mut impl Read, name: &str) -> Result<Value> {
    let mut bytes = Vec::new();
    entry
        .read_to_end(&mut bytes)
        .with_context(|| format!("reading {name}"))?;
    serde_json::from_slice(&bytes).with_context(|| format!("parsing {name}"))
}

/// The minified JSON of one jar entry's parsed value.
fn minified(value: &Value, name: &str) -> Result<String> {
    serde_json::to_string(value).with_context(|| format!("writing {name}"))
}

/// The synchronized registries in send order: `(registry, [(entry, JSON)])`.
type SyncedEntries = Vec<(String, Vec<(String, String)>)>;

/// Puts the synchronized entries in the registries' send order, each sorted in vanilla
/// registry order, and fails loudly when a synchronized registry is not in the jar.
fn finish_synced(
    synced_names: Vec<&'static str>,
    synced: &mut HashMap<String, Vec<(String, String)>>,
    dynamic: &BTreeMap<String, Vec<String>>,
) -> Result<SyncedEntries> {
    let mut synced_out: SyncedEntries = Vec::with_capacity(synced_names.len());
    for name in synced_names {
        let mut entries = synced
            .remove(name)
            .with_context(|| format!("synchronized registry {name} is not in the server jar"))?;
        entries.sort_by(|a, b| vanilla_order(&format!("{}.json", a.0), &format!("{}.json", b.0)));
        ensure!(
            dynamic
                .get(name)
                .is_some_and(|ids| ids.len() == entries.len()),
            "{name}: the synchronized entries differ from the registry listing"
        );
        synced_out.push((name.to_owned(), entries));
    }
    Ok(synced_out)
}

/// Sorts the provider tables by id, keeps only the predicates the context providers name
/// by id (in id order), and fails loudly when a provider registry is empty or a named
/// predicate is not in the jar: an empty table must never look like the jar's data. The
/// context providers are still parsed values here, so the predicate references are read
/// from them before they are written minified.
fn finish_providers(
    ints: Vec<(String, Value)>,
    floats: Vec<(String, Value)>,
    mut enchantment_providers: Vec<(String, String)>,
    all_predicates: Vec<(String, String)>,
) -> Result<LoadedProviders> {
    ensure!(
        !ints.is_empty(),
        "context_int_provider: no entries in the server jar"
    );
    ensure!(
        !floats.is_empty(),
        "context_float_provider: no entries in the server jar"
    );
    ensure!(
        !enchantment_providers.is_empty(),
        "enchantment_provider: no entries in the server jar"
    );
    let mut referenced: BTreeSet<String> = BTreeSet::new();
    for (id, value) in &ints {
        collect_predicate_refs(value, &mut referenced)
            .with_context(|| format!("context_int_provider {id}"))?;
    }
    for (id, value) in &floats {
        collect_predicate_refs(value, &mut referenced)
            .with_context(|| format!("context_float_provider {id}"))?;
    }
    let available: BTreeMap<String, String> = all_predicates.into_iter().collect();
    let mut predicates: Vec<(String, String)> = Vec::with_capacity(referenced.len());
    for id in &referenced {
        let json = available
            .get(id)
            .with_context(|| format!("unknown predicate {id} named by a context provider"))?
            .clone();
        predicates.push((id.clone(), json));
    }
    let minify_all = |entries: Vec<(String, Value)>| -> Result<Vec<(String, String)>> {
        let mut out: Vec<(String, String)> = Vec::with_capacity(entries.len());
        for (id, value) in entries {
            out.push((id.clone(), minified(&value, &id)?));
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    };
    enchantment_providers.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(LoadedProviders {
        int_providers: minify_all(ints)?,
        float_providers: minify_all(floats)?,
        predicates,
        enchantment_providers,
    })
}

/// Sorts the villager trades and trade sets by id and fails loudly when a registry is
/// empty or its read entries differ from the registry listing collected in the same
/// pass: an empty table must never look like the jar's data. The entries keep the order
/// of their own JSON (a trade set's pool order is offer order); the listing order of the
/// files themselves is not visible to the game, which looks trades up by id.
fn finish_trades(
    mut trades: Vec<(String, String)>,
    mut trade_sets: Vec<(String, String)>,
    dynamic: &BTreeMap<String, Vec<String>>,
) -> Result<LoadedTrades> {
    ensure!(
        !trades.is_empty(),
        "villager_trade: no entries in the server jar"
    );
    ensure!(
        !trade_sets.is_empty(),
        "trade_set: no entries in the server jar"
    );
    for (name, entries) in [
        ("minecraft:villager_trade", &trades),
        ("minecraft:trade_set", &trade_sets),
    ] {
        ensure!(
            dynamic
                .get(name)
                .is_some_and(|ids| ids.len() == entries.len()),
            "{name}: the trade entries differ from the registry listing"
        );
    }
    trades.sort_by(|a, b| a.0.cmp(&b.0));
    trade_sets.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(LoadedTrades { trades, trade_sets })
}

/// Collects the predicate ids one context provider names in its conditions. A string
/// provider is a reference to another provider, not a predicate; a condition that is an
/// inline predicate names none. An unknown provider or predicate type fails loudly, so a
/// predicate reference hidden in a shape the walker does not know is never dropped.
fn collect_predicate_refs(value: &Value, referenced: &mut BTreeSet<String>) -> Result<()> {
    let object = match value {
        Value::Number(_) | Value::String(_) => return Ok(()),
        Value::Object(object) => object,
        other => bail!("unexpected provider {other}"),
    };
    let kind = object
        .get("type")
        .and_then(Value::as_str)
        .context("provider without a type")?;
    let field = |key: &str| -> Result<&Value> {
        object
            .get(key)
            .with_context(|| format!("{kind} without {key}"))
    };
    match kind {
        "minecraft:constant" => Ok(()),
        "minecraft:div" => {
            collect_predicate_refs(field("left")?, referenced)?;
            collect_predicate_refs(field("right")?, referenced)
        }
        "minecraft:conditional" => {
            collect_condition_ref(field("condition")?, referenced)?;
            collect_predicate_refs(field("on_true")?, referenced)?;
            match object.get("on_false") {
                Some(on_false) => collect_predicate_refs(on_false, referenced),
                None => Ok(()),
            }
        }
        "minecraft:number_dispatcher" => {
            for case in field("cases")?.as_array().context("cases is not a list")? {
                collect_condition_ref(
                    case.get("condition").context("a case without condition")?,
                    referenced,
                )?;
                collect_predicate_refs(
                    case.get("value").context("a case without value")?,
                    referenced,
                )?;
            }
            match object.get("default") {
                Some(default) => collect_predicate_refs(default, referenced),
                None => Ok(()),
            }
        }
        "minecraft:weighted_list" => {
            for entry in field("distribution")?
                .as_array()
                .context("distribution is not a list")?
            {
                collect_predicate_refs(
                    entry.get("data").context("an entry without data")?,
                    referenced,
                )?;
            }
            Ok(())
        }
        other => bail!("unsupported provider type {other}"),
    }
}

/// Collects one condition's predicate id, or checks an inline predicate's type.
fn collect_condition_ref(value: &Value, referenced: &mut BTreeSet<String>) -> Result<()> {
    match value {
        Value::String(id) => {
            referenced.insert(id.clone());
            Ok(())
        }
        inline => {
            let kind = inline
                .get("type")
                .and_then(Value::as_str)
                .context("predicate without a type")?;
            ensure!(
                kind == "minecraft:match_block",
                "unsupported predicate type {kind}"
            );
            Ok(())
        }
    }
}

/// Keeps only the biome fields the network codec sends.
fn retain_biome_fields(value: &mut Value) {
    if let Value::Object(map) = value {
        map.retain(|key, _| BIOME_NETWORK_FIELDS.contains(&key.as_str()));
    }
}

/// The kept fields of one dimension type from its jar JSON.
fn dimension_fields(name: &str, value: &Value) -> Result<plank_data::dimension::DimensionTypeData> {
    let int = |key: &str| -> Result<i32> {
        let raw = value[key]
            .as_i64()
            .with_context(|| format!("{name}.{key}"))?;
        i32::try_from(raw).with_context(|| format!("{name}.{key}"))
    };
    let bool_ = |key: &str| -> Result<bool> {
        value[key]
            .as_bool()
            .with_context(|| format!("{name}.{key}"))
    };
    // A boolean environment attribute set by the dimension type; absent means the
    // attribute's default, false for both fluid attributes.
    let attribute = |key: &str| -> Result<bool> {
        match &value["attributes"][key] {
            Value::Null => Ok(false),
            Value::Bool(flag) => Ok(*flag),
            other => bail!("{name}: attribute {key} is not a boolean: {other}"),
        }
    };
    Ok(plank_data::dimension::DimensionTypeData {
        name: name.to_owned(),
        min_y: int("min_y")?,
        height: int("height")?,
        logical_height: int("logical_height")?,
        has_skylight: bool_("has_skylight")?,
        has_ceiling: bool_("has_ceiling")?,
        coordinate_scale: value["coordinate_scale"]
            .as_f64()
            .with_context(|| format!("{name}.coordinate_scale"))?,
        fast_lava: attribute("minecraft:gameplay/fast_lava")?,
        water_evaporates: attribute("minecraft:gameplay/water_evaporates")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jar_entries_map_to_registries() {
        assert_eq!(
            classify("data/minecraft/damage_type/fell_out_of_world.json"),
            Some((
                "minecraft:damage_type".to_owned(),
                "minecraft:fell_out_of_world".to_owned()
            ))
        );
        assert_eq!(
            classify("data/minecraft/worldgen/biome/plains.json"),
            Some((
                "minecraft:worldgen/biome".to_owned(),
                "minecraft:plains".to_owned()
            ))
        );
        assert_eq!(
            classify("data/minecraft/villager_trade/armorer/1/emerald.json"),
            Some((
                "minecraft:villager_trade".to_owned(),
                "minecraft:armorer/1/emerald".to_owned()
            ))
        );
        // The built-in pack only: the shipped experimental packs and the non-registry
        // folders (tags, recipes, structures, loot, ...) are not registries here.
        assert_eq!(
            classify("data/minecraft/datapacks/trade_rebalance/data/minecraft/damage_type/x.json"),
            None
        );
        assert_eq!(
            classify("data/minecraft/tags/block/mineable/pickaxe.json"),
            None
        );
        assert_eq!(classify("data/minecraft/recipe/stick.json"), None);
        assert_eq!(
            classify("data/minecraft/structure/village/plains/houses/a.nbt"),
            None
        );
        assert_eq!(classify("data/other/damage_type/x.json"), None);
        assert_eq!(classify("assets/minecraft/lang/en_us.json"), None);
        assert_eq!(classify("data/minecraft/damage_type/x.txt"), None);
    }

    #[test]
    fn vanilla_order_uses_the_json_suffix() {
        // `a-b.json` sorts before `a.json` because `-` precedes `.`.
        let mut ids = vec!["minecraft:a", "minecraft:a-b", "minecraft:b"];
        ids.sort_by(|a, b| vanilla_order(&format!("{a}.json"), &format!("{b}.json")));
        assert_eq!(ids, ["minecraft:a-b", "minecraft:a", "minecraft:b"]);
    }

    #[test]
    fn biome_entries_keep_only_network_fields() {
        let mut value = serde_json::json!({
            "temperature": 0.8,
            "features": ["minecraft:trees_plains"],
            "carvers": "minecraft:cave",
            "effects": {"water_color": "#3f76e4"},
            "has_precipitation": true,
            "downfall": 0.4,
            "temperature_modifier": "frozen",
            "attributes": {},
            "spawners": {},
        });
        retain_biome_fields(&mut value);
        assert_eq!(
            value,
            serde_json::json!({
                "temperature": 0.8,
                "effects": {"water_color": "#3f76e4"},
                "has_precipitation": true,
                "downfall": 0.4,
                "temperature_modifier": "frozen",
                "attributes": {},
            })
        );
    }

    #[test]
    fn dimension_fields_come_from_the_jar_json() {
        let value = serde_json::json!({
            "min_y": -64,
            "height": 256,
            "logical_height": 128,
            "has_skylight": false,
            "has_ceiling": true,
            "coordinate_scale": 8.0,
            "attributes": {
                "minecraft:gameplay/fast_lava": true,
                "minecraft:gameplay/water_evaporates": true,
                "minecraft:visual/fog_color": "#000000"
            }
        });
        let data = dimension_fields("minecraft:the_nether", &value).unwrap();
        assert_eq!(data.name, "minecraft:the_nether");
        assert_eq!(
            (data.min_y, data.height, data.logical_height),
            (-64, 256, 128)
        );
        assert!(!data.has_skylight && data.has_ceiling);
        assert_eq!(data.coordinate_scale, 8.0);
        assert!(data.fast_lava && data.water_evaporates);

        // Absent attributes take their default, false.
        let value = serde_json::json!({
            "min_y": 0, "height": 256, "logical_height": 256,
            "has_skylight": true, "has_ceiling": false, "coordinate_scale": 1.0,
            "attributes": {}
        });
        let data = dimension_fields("minecraft:the_end", &value).unwrap();
        assert!(!data.fast_lava && !data.water_evaporates);
        assert!(dimension_fields("minecraft:bad", &serde_json::json!({})).is_err());
    }

    #[test]
    fn predicate_references_come_from_conditions_only() {
        let mut referenced = BTreeSet::new();
        let value = serde_json::json!({
            "type": "minecraft:div",
            "left": {"type": "minecraft:conditional", "condition": "t:pred",
                     "on_true": "t:other_provider", "on_false": 2},
            "right": {"type": "minecraft:number_dispatcher", "cases": [
                {"condition": {"type": "minecraft:match_block", "blocks": "t:block"}, "value": 1},
                {"condition": "t:second_pred", "value":
                    {"type": "minecraft:weighted_list",
                     "distribution": [{"data": {"type": "minecraft:conditional",
                        "condition": "t:third_pred", "on_true": 3}, "weight": 1}]}}],
             "default": 0}
        });
        collect_predicate_refs(&value, &mut referenced).unwrap();
        assert_eq!(
            referenced.iter().map(String::as_str).collect::<Vec<_>>(),
            ["t:pred", "t:second_pred", "t:third_pred"]
        );
        // A constant and a plain reference name no predicate.
        let mut referenced = BTreeSet::new();
        collect_predicate_refs(&serde_json::json!("t:other_provider"), &mut referenced).unwrap();
        collect_predicate_refs(
            &serde_json::json!({"type": "minecraft:constant", "value": 4}),
            &mut referenced,
        )
        .unwrap();
        assert!(referenced.is_empty());
        // An unknown shape fails loudly instead of dropping a possible reference.
        assert!(
            collect_predicate_refs(
                &serde_json::json!({"type": "minecraft:uniform", "min": 1, "max": 2}),
                &mut referenced
            )
            .is_err()
        );
        assert!(
            collect_predicate_refs(
                &serde_json::json!({"type": "minecraft:conditional",
                    "condition": {"type": "minecraft:match_tool"}, "on_true": 1}),
                &mut referenced
            )
            .is_err()
        );
    }

    #[test]
    fn predicate_entries_map_to_their_identifiers() {
        assert_eq!(
            predicate_id("data/minecraft/predicate/block/fast.json"),
            Some("minecraft:block/fast".to_owned())
        );
        assert_eq!(
            predicate_id("data/minecraft/predicate/block/fast.txt"),
            None
        );
        // The shipped experimental packs are not the built-in pack.
        assert_eq!(
            predicate_id("data/minecraft/datapacks/x/data/minecraft/predicate/a.json"),
            None
        );
        assert_eq!(
            predicate_id("data/minecraft/context_int_provider/a.json"),
            None
        );
    }

    #[test]
    fn tag_files_map_to_their_paths() {
        assert_eq!(
            tag_file_path("data/minecraft/tags/worldgen/biome/is_ocean.json"),
            Some("worldgen/biome/is_ocean".to_owned())
        );
        assert_eq!(
            tag_file_path("data/minecraft/tags/block/mineable/pickaxe.json"),
            Some("block/mineable/pickaxe".to_owned())
        );
        assert_eq!(tag_file_path("data/minecraft/tags/block/a.txt"), None);
        // The shipped experimental packs are not the built-in pack.
        assert_eq!(
            tag_file_path("data/minecraft/datapacks/x/data/minecraft/tags/block/a.json"),
            None
        );
        assert_eq!(tag_file_path("data/minecraft/block/a.json"), None);
    }

    fn resolve_for_test(
        raw: &BTreeMap<String, Value>,
        entries: &BTreeSet<String>,
        tag: &str,
    ) -> Result<Vec<String>> {
        let mut stack = Vec::new();
        let mut cache = HashMap::new();
        resolve_tag(tag, raw, entries, &mut stack, &mut cache)
    }

    #[test]
    fn tag_resolution_expands_nested_tags_in_file_order() {
        let raw: BTreeMap<String, Value> = [
            (
                "test:outer",
                serde_json::json!({"values": ["test:b", "#test:inner", "test:a", "#test:inner"]}),
            ),
            (
                "test:inner",
                serde_json::json!({"values": ["test:c", "test:b"]}),
            ),
        ]
        .into_iter()
        .map(|(id, value)| (id.to_owned(), value))
        .collect();
        let entries: BTreeSet<String> = ["test:a", "test:b", "test:c"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        // File order after expansion, first occurrence kept: the nested tag's `test:b`
        // duplicate and its second expansion add nothing.
        assert_eq!(
            resolve_for_test(&raw, &entries, "test:outer").unwrap(),
            ["test:b", "test:c", "test:a"]
        );
    }

    #[test]
    fn tag_resolution_skips_unknown_entries_that_are_not_required() {
        let raw: BTreeMap<String, Value> = [(
            "test:tag",
            serde_json::json!({"values": [
                {"id": "test:missing", "required": false},
                {"id": "#test:absent", "required": false},
                "test:present",
            ]}),
        )]
        .into_iter()
        .map(|(id, value)| (id.to_owned(), value))
        .collect();
        let entries: BTreeSet<String> = ["test:present"].into_iter().map(str::to_owned).collect();
        assert_eq!(
            resolve_for_test(&raw, &entries, "test:tag").unwrap(),
            ["test:present"]
        );
    }

    #[test]
    fn tag_resolution_fails_on_unknown_required_entries_and_cycles() {
        let entries: BTreeSet<String> = ["test:present"].into_iter().map(str::to_owned).collect();
        let one = |values: Value| {
            BTreeMap::from([("test:tag".to_owned(), serde_json::json!({"values": values}))])
        };
        // A plain string entry is required.
        assert!(
            resolve_for_test(
                &one(serde_json::json!(["test:missing"])),
                &entries,
                "test:tag"
            )
            .is_err()
        );
        // An object without `required` is required too.
        assert!(
            resolve_for_test(
                &one(serde_json::json!([{"id": "test:missing"}])),
                &entries,
                "test:tag"
            )
            .is_err()
        );
        // A required nested tag that does not exist fails.
        assert!(
            resolve_for_test(
                &one(serde_json::json!(["#test:absent"])),
                &entries,
                "test:tag"
            )
            .is_err()
        );
        // A cycle through nested tags fails, as does a tag naming itself.
        let cyclic: BTreeMap<String, Value> = [
            ("test:a", serde_json::json!({"values": ["#test:b"]})),
            ("test:b", serde_json::json!({"values": ["#test:a"]})),
        ]
        .into_iter()
        .map(|(id, value)| (id.to_owned(), value))
        .collect();
        let message = format!(
            "{:#}",
            resolve_for_test(&cyclic, &entries, "test:a").unwrap_err()
        );
        assert!(message.contains("tag cycle"), "{message}");
        let selfish = one(serde_json::json!(["#test:tag"]));
        assert!(resolve_for_test(&selfish, &entries, "test:tag").is_err());
        // A malformed entry shape fails loudly.
        assert!(resolve_for_test(&one(serde_json::json!([7])), &entries, "test:tag").is_err());
    }

    /// The loader reads both releases' provider tables from their jars: the counts, the
    /// id order and spot values of every table, and the installed slots hold the same
    /// tables the accessors serve.
    #[test]
    fn the_loader_reads_the_providers_from_the_jar() {
        crate::testing::install_registries().expect("official server jars");
        for version in plank_data::game_version::ALL {
            let release = crate::version::game_version(version.name()).unwrap();
            let loaded = crate::testing::assets_for(release)
                .expect("official server jar")
                .registry_data()
                .expect("registry data");
            let providers = &loaded.providers;
            assert_eq!(providers.int_providers.len(), 26, "{version} int providers");
            assert_eq!(
                providers.float_providers.len(),
                4,
                "{version} float providers"
            );
            assert_eq!(providers.predicates.len(), 1, "{version} predicates");
            assert_eq!(
                providers.enchantment_providers.len(),
                7,
                "{version} enchantment providers"
            );
            for table in [
                &providers.int_providers,
                &providers.float_providers,
                &providers.predicates,
                &providers.enchantment_providers,
            ] {
                assert!(
                    table.windows(2).all(|w| w[0].0 < w[1].0),
                    "{version} providers sorted by id"
                );
            }

            assert_eq!(
                providers.int_providers.first().map(|(id, _)| id.as_str()),
                Some("minecraft:brewing/uses_default")
            );
            assert_eq!(
                provider_entry(&providers.int_providers, "minecraft:brewing/uses_default"),
                Some("20")
            );
            assert_eq!(
                provider_entry(
                    &providers.float_providers,
                    "minecraft:brewing/speed_default"
                ),
                Some("1.0")
            );
            let coal =
                provider_entry(&providers.int_providers, "minecraft:cooking/time_coal").unwrap();
            assert!(coal.contains(r#""type":"minecraft:div""#) && coal.contains(r#""left":1600"#));
            assert_eq!(
                provider_entry(&providers.predicates, "minecraft:block/fast_cooking"),
                Some(
                    r#"{"type":"minecraft:match_block","blocks":["minecraft:smoker","minecraft:blast_furnace"]}"#
                )
            );
            assert_eq!(
                provider_entry(
                    &providers.enchantment_providers,
                    "minecraft:raid/vindicator"
                ),
                Some(
                    r#"{"type":"minecraft:single","enchantment":"minecraft:sharpness","level":1}"#
                )
            );
            assert_eq!(
                providers
                    .enchantment_providers
                    .first()
                    .map(|(id, _)| id.as_str()),
                Some("minecraft:enderman_loot_drop")
            );
            let installed = plank_data::providers::installed_context_providers(version)
                .expect("context providers installed");
            assert_eq!(
                owned(installed.int_providers),
                loaded.providers.int_providers
            );
            assert_eq!(
                owned(installed.float_providers),
                loaded.providers.float_providers
            );
            assert_eq!(owned(installed.predicates), loaded.providers.predicates);
            assert_eq!(
                owned(
                    plank_data::enchantment_providers::installed_enchantment_providers(version)
                        .expect("enchantment providers installed")
                ),
                loaded.providers.enchantment_providers
            );
        }
    }

    /// The loader reads both releases' villager trades and trade sets from their jars:
    /// the counts, the ids against the registry listing of the same pass, spot values
    /// (the farmer's cake, the weaponsmith's iron sword, one trade set whole, and the
    /// 26.4-only icicle), and the installed slots hold the same tables.
    #[test]
    fn the_loader_reads_the_trades_from_the_jar() {
        crate::testing::install_registries().expect("official server jars");
        for version in plank_data::game_version::ALL {
            let release = crate::version::game_version(version.name()).unwrap();
            let loaded = crate::testing::assets_for(release)
                .expect("official server jar")
                .registry_data()
                .expect("registry data");
            let trades = &loaded.trades;
            let expected = match version {
                plank_data::GameVersion::V26_3 => 391,
                plank_data::GameVersion::V26_4 => 393,
            };
            assert_eq!(trades.trades.len(), expected, "{version} trades");
            assert_eq!(trades.trade_sets.len(), 68, "{version} trade sets");
            for (registry, table) in [
                ("minecraft:villager_trade", &trades.trades),
                ("minecraft:trade_set", &trades.trade_sets),
            ] {
                let mut listed: Vec<String> = loaded
                    .dynamic
                    .iter()
                    .find(|(name, _)| name == registry)
                    .map(|(_, ids)| ids.clone())
                    .unwrap();
                listed.sort();
                let read: Vec<String> = table.iter().map(|(id, _)| id.clone()).collect();
                assert_eq!(read, listed, "{version} {registry} ids");
                assert!(
                    table.windows(2).all(|w| w[0].0 < w[1].0),
                    "{version} {registry} sorted by id"
                );
            }
            let cake = provider_entry(&trades.trades, "minecraft:farmer/4/emerald_cake").unwrap();
            let sword = provider_entry(
                &trades.trades,
                "minecraft:weaponsmith/1/emerald_enchanted_iron_sword",
            )
            .unwrap();
            match version {
                plank_data::GameVersion::V26_3 => {
                    assert!(cake.contains(r#""count":3"#), "{cake}");
                    assert!(sword.contains(r#""max_uses":12"#), "{sword}");
                    assert!(
                        provider_entry(&trades.trades, "minecraft:wandering_trader/emerald_icicle")
                            .is_none()
                    );
                }
                plank_data::GameVersion::V26_4 => {
                    assert!(!cake.contains(r#""count":3"#), "{cake}");
                    assert!(sword.contains(r#""max_uses":3"#), "{sword}");
                    assert_eq!(
                        provider_entry(&trades.trades, "minecraft:wandering_trader/emerald_icicle"),
                        Some(
                            r#"{"gives":{"count":2,"id":"minecraft:icicle"},"max_uses":5,"reputation_discount":0.05,"wants":{"id":"minecraft:emerald"}}"#
                        )
                    );
                }
            }
            assert_eq!(
                provider_entry(&trades.trade_sets, "minecraft:farmer/level_4"),
                Some(
                    r##"{"amount":2,"random_sequence":"minecraft:trade_set/farmer/level_4","trades":"#minecraft:farmer/level_4"}"##
                )
            );
            let installed = plank_data::trades::tables(version);
            assert_eq!(owned(installed.trades), trades.trades, "{version} trades");
            assert_eq!(
                owned(installed.trade_sets),
                trades.trade_sets,
                "{version} trade sets"
            );
        }
    }

    fn provider_entry<'a>(table: &'a [(String, String)], id: &str) -> Option<&'a str> {
        table
            .iter()
            .find(|(entry, _)| entry == id)
            .map(|(_, json)| json.as_str())
    }

    fn owned(table: &[(&str, &str)]) -> Vec<(String, String)> {
        table
            .iter()
            .map(|(id, json)| ((*id).to_owned(), (*json).to_owned()))
            .collect()
    }

    /// The loader reads both releases from their jars: every dynamic registry's listing
    /// (counts and spot order), every synchronized registry in send order with its entry
    /// count, the canonical dimension fields, and the computed translations of the
    /// synchronized registries -- all through the installed tables the accessors serve.
    #[test]
    fn the_loader_reads_both_releases_from_the_jar() {
        crate::testing::install_registries().expect("official server jars");
        for version in plank_data::game_version::ALL {
            let release = crate::version::game_version(version.name()).unwrap();
            let loaded = crate::testing::assets_for(release)
                .expect("official server jar")
                .registry_data()
                .expect("registry data");
            assert_counts(version, &loaded);
            assert_spot_values(version, &loaded);
        }
        assert_installed_accessors();
        assert_computed_translations();
    }

    fn assert_counts(version: plank_data::GameVersion, loaded: &LoadedRegistries) {
        let (dynamic, synced, entries) = match version {
            plank_data::GameVersion::V26_3 => (53, 32, 432),
            plank_data::GameVersion::V26_4 => (55, 34, 601),
        };
        assert_eq!(
            loaded.dynamic.len(),
            dynamic,
            "{version} dynamic registries"
        );
        assert_eq!(
            loaded.synced.len(),
            synced,
            "{version} synchronized registries"
        );
        assert_eq!(
            loaded
                .synced
                .iter()
                .map(|(_, entries)| entries.len())
                .sum::<usize>(),
            entries,
            "{version} synchronized entries"
        );
        let names: Vec<&str> = loaded
            .synced
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        let expected: Vec<&str> = plank_data::registry::synced_registry_names(version).collect();
        assert_eq!(names, expected, "{version} send order");
    }

    fn assert_spot_values(version: plank_data::GameVersion, loaded: &LoadedRegistries) {
        let plains = match version {
            plank_data::GameVersion::V26_3 => 41,
            plank_data::GameVersion::V26_4 => 42,
        };
        let biomes = loaded
            .dynamic
            .iter()
            .find(|(name, _)| name == "minecraft:worldgen/biome")
            .map(|(_, ids)| ids)
            .unwrap();
        assert_eq!(
            biomes.first().map(String::as_str),
            Some("minecraft:badlands")
        );
        assert_eq!(
            biomes.get(plains).map(String::as_str),
            Some("minecraft:plains")
        );
        let trades = loaded
            .dynamic
            .iter()
            .find(|(name, _)| name == "minecraft:villager_trade")
            .map(|(_, ids)| ids.len())
            .unwrap();
        assert_eq!(
            trades,
            match version {
                plank_data::GameVersion::V26_3 => 391,
                plank_data::GameVersion::V26_4 => 393,
            }
        );
        // The biome network form keeps only the network fields, in the jar's order.
        let (_, biome_entries) = loaded
            .synced
            .iter()
            .find(|(name, _)| name == "minecraft:worldgen/biome")
            .unwrap();
        let plains_json: Value = serde_json::from_str(&biome_entries[plains].1).unwrap();
        let keys: Vec<&str> = plains_json
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert!(
            keys.iter().all(|key| BIOME_NETWORK_FIELDS.contains(key)),
            "{keys:?}"
        );
        assert!(plains_json.get("features").is_none());
        let dimensions: Vec<&str> = loaded
            .synced
            .iter()
            .find(|(name, _)| name == "minecraft:dimension_type")
            .map(|(_, entries)| entries.iter().map(|(id, _)| id.as_str()).collect())
            .unwrap();
        assert_eq!(
            dimensions,
            [
                "minecraft:overworld",
                "minecraft:overworld_caves",
                "minecraft:the_end",
                "minecraft:the_nether"
            ]
        );
        assert_eq!(loaded.dimension_types.len(), 4);
    }

    fn assert_installed_accessors() {
        let biomes = plank_data::registry::synced_registry("minecraft:worldgen/biome").unwrap();
        assert_eq!(biomes.id_of("minecraft:plains"), Some(42));
        let dims = plank_data::registry::registry_data("minecraft:dimension_type").unwrap();
        assert_eq!(dims.len(), 4);
        let nether = plank_data::dimension::dimension_type("minecraft:the_nether").unwrap();
        assert_eq!(
            (nether.min_y, nether.height, nether.logical_height),
            (0, 256, 128)
        );
        assert!(nether.fast_lava && nether.water_evaporates);
        let overworld = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        assert!(overworld.has_skylight && !overworld.fast_lava);
        for version in plank_data::game_version::ALL {
            let tables = plank_data::providers::tables(version);
            assert_eq!(tables.int_providers.len(), 26, "{version}");
            assert_eq!(tables.float_providers.len(), 4, "{version}");
            assert_eq!(tables.predicates.len(), 1, "{version}");
            assert_eq!(
                plank_data::enchantment_providers::providers(version).len(),
                7,
                "{version}"
            );
        }
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            assert_eq!(
                plank_data::providers::int_provider("minecraft:brewing/uses_default"),
                Some("20")
            );
            assert_eq!(
                plank_data::enchantment_providers::provider("minecraft:raid/vindicator"),
                Some(
                    r#"{"type":"minecraft:single","enchantment":"minecraft:sharpness","level":1}"#
                )
            );
        });
    }

    fn assert_computed_translations() {
        let dynamic =
            plank_data::translation::dynamic_translations().expect("both releases installed");
        let names: Vec<&str> = dynamic.iter().map(|table| table.registry).collect();
        let expected: Vec<&str> = plank_data::registry::synced_registry_names(
            plank_data::translation::canonical_version(),
        )
        .collect();
        assert_eq!(names, expected);
        let biome = plank_data::translation::registry("minecraft:worldgen/biome").unwrap();
        assert_eq!(biome.to_26_3(42), Some(41));
        assert!(biome.only_26_4.contains(&"minecraft:ice_caves"));
        let sounds = plank_data::translation::registry("minecraft:block_sound_set").unwrap();
        assert_eq!(sounds.only_26_4.len(), 138);
        assert!(sounds.only_26_3.is_empty());
    }

    /// The providers are read through the same cached jar as the registry data, in the
    /// same pass: without a verified jar installing from an empty cache fails with the
    /// expected SHA-1 and jar path, never with empty provider tables.
    #[test]
    fn installing_providers_from_an_empty_cache_fails_naming_the_expected_jar() {
        let dir = tempfile::tempdir().unwrap();
        let version = crate::version::game_version("26.3").unwrap();
        let error = Assets::cached(version, dir.path()).unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains(version.server_sha1), "{message}");
        assert!(
            message.contains(&format!("mojang_{}.jar", version.id)),
            "{message}"
        );
    }

    /// The tags are read through the same cached jar as the registry data, in the same
    /// pass: without a verified jar installing from an empty cache fails with the expected
    /// SHA-1 and jar path, never with empty tag tables.
    #[test]
    fn installing_tags_from_an_empty_cache_fails_naming_the_expected_jar() {
        let dir = tempfile::tempdir().unwrap();
        let version = crate::version::game_version("26.3").unwrap();
        let error = Assets::cached(version, dir.path()).unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains(version.server_sha1), "{message}");
        assert!(
            message.contains(&format!("mojang_{}.jar", version.id)),
            "{message}"
        );
    }

    /// The trades are read through the same cached jar as the registry data, in the
    /// same pass: without a verified jar installing from an empty cache fails with the
    /// expected SHA-1 and jar path, never with empty trade tables.
    #[test]
    fn installing_trades_from_an_empty_cache_fails_naming_the_expected_jar() {
        let dir = tempfile::tempdir().unwrap();
        let version = crate::version::game_version("26.3").unwrap();
        let error = Assets::cached(version, dir.path()).unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains(version.server_sha1), "{message}");
        assert!(
            message.contains(&format!("mojang_{}.jar", version.id)),
            "{message}"
        );
    }

    #[test]
    fn an_empty_cache_fails_naming_the_expected_jar() {
        let dir = tempfile::tempdir().unwrap();
        let version = crate::version::game_version("26.4").unwrap();
        let error = Assets::cached(version, dir.path()).unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains(version.server_sha1), "{message}");
        assert!(
            message.contains(&format!("mojang_{}.jar", version.id)),
            "{message}"
        );
    }
}
