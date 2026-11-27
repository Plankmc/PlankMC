//! Structure templates placed by configured features (M12, layer 6).
//!
//! The `minecraft:fossil` and `minecraft:template` features (fossils, the desert well) place
//! vanilla structure templates: gzipped NBT files under `data/<ns>/structure/` in the server
//! jar. This step reads the ids those features name in the extracted
//! `worldgen/feature.json`, reads each template out of the jar and writes them compactly to
//! `data/<version>/worldgen/structure_template.json` as an ordered map `{id: template}`:
//!
//! * `size`: `[x, y, z]`;
//! * `palette`: block states in the data-pack form (`"id"` or `{"id", "properties"}`);
//! * `blocks`: `[x, y, z, palette index]` in file order, with a fifth element, the block
//!   entity NBT as JSON (numbers, strings, arrays, objects), for blocks that carry one.
//!
//! Only single-palette templates without entities occur among the feature templates; anything
//! else is rejected so a future version cannot be extracted silently wrong.

use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use indexmap::IndexMap;
use plank_nbt::{Compound, Tag};
use serde_json::{Map, Value, json};

/// The file stem and generated table name of the templates.
pub const STRUCTURE_TEMPLATES: (&str, &str) = ("structure_template", "STRUCTURE_TEMPLATES");

/// Refreshes `structure_template.json` in `worldgen_dir` from the templates in `inner_jar`
/// that the configured features in `worldgen_dir/feature.json` name.
pub fn write(inner_jar: &Path, worldgen_dir: &Path) -> Result<()> {
    let features = crate::extract::read_json(&worldgen_dir.join("feature.json"))?;
    let mut ids = BTreeSet::new();
    collect_ids(&features, &mut ids)?;
    let mut archive = zip::ZipArchive::new(fs::File::open(inner_jar)?)?;
    let mut templates = IndexMap::new();
    for id in &ids {
        let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
        let entry = format!("data/{namespace}/structure/{path}.nbt");
        let mut compressed = Vec::new();
        archive
            .by_name(&entry)
            .with_context(|| format!("{entry} not found in {}", inner_jar.display()))?
            .read_to_end(&mut compressed)?;
        let mut bytes = Vec::new();
        flate2::read::GzDecoder::new(compressed.as_slice()).read_to_end(&mut bytes)?;
        let (_, root) =
            plank_nbt::from_file_bytes(&bytes).with_context(|| format!("decoding {entry}"))?;
        templates.insert(
            id.clone(),
            compact(&root).with_context(|| format!("template {id}"))?,
        );
    }
    crate::extract::write_json_minified(
        &worldgen_dir.join(format!("{}.json", STRUCTURE_TEMPLATES.0)),
        &serde_json::to_value(&templates)?,
    )?;
    eprintln!(
        "worldgen: {} ({} entries)",
        STRUCTURE_TEMPLATES.0,
        templates.len()
    );
    Ok(())
}

/// Every template id a `minecraft:fossil` or `minecraft:template` feature names, nested
/// (inline) features included.
fn collect_ids(value: &Value, ids: &mut BTreeSet<String>) -> Result<()> {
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
                collect_ids(child, ids)?;
            }
        }
        Value::Array(values) => {
            for child in values {
                collect_ids(child, ids)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// The compact form of one template (see the module documentation).
fn compact(root: &Compound) -> Result<Value> {
    ensure!(
        !root.contains_key("palettes"),
        "multi-palette templates are not supported"
    );
    ensure!(
        root.list("entities").is_none_or(<[Tag]>::is_empty),
        "templates with entities are not supported"
    );
    let size = ints(root.list("size").context("no size")?)?;
    ensure!(size.len() == 3, "size must have three components");
    let palette = root
        .list("palette")
        .context("no palette")?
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
        .collect::<Result<Vec<_>>>()?;
    let blocks = root
        .list("blocks")
        .context("no blocks")?
        .iter()
        .map(|block| {
            let Tag::Compound(block) = block else {
                bail!("blocks must be compounds");
            };
            let pos = ints(block.list("pos").context("block without pos")?)?;
            ensure!(pos.len() == 3, "block pos must have three components");
            let state = block.int("state").context("block without state")?;
            ensure!(
                usize::try_from(state).is_ok_and(|state| state < palette.len()),
                "block state {state} outside the palette"
            );
            let mut entry = vec![json!(pos[0]), json!(pos[1]), json!(pos[2]), json!(state)];
            if let Some(nbt) = block.compound("nbt") {
                entry.push(compound_json(nbt));
            }
            Ok(Value::Array(entry))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(json!({"size": size, "palette": palette, "blocks": blocks}))
}

fn ints(list: &[Tag]) -> Result<Vec<i32>> {
    list.iter()
        .map(|tag| match tag {
            Tag::Int(value) => Ok(*value),
            _ => bail!("expected an int list"),
        })
        .collect()
}

fn compound_json(compound: &Compound) -> Value {
    Value::Object(
        compound
            .iter()
            .map(|(name, tag)| (name.to_owned(), tag_json(tag)))
            .collect(),
    )
}

fn tag_json(tag: &Tag) -> Value {
    match tag {
        Tag::Byte(value) => json!(value),
        Tag::Short(value) => json!(value),
        Tag::Int(value) => json!(value),
        Tag::Long(value) => json!(value),
        Tag::Float(value) => json!(value),
        Tag::Double(value) => json!(value),
        Tag::ByteArray(values) => json!(values),
        Tag::String(value) => json!(value),
        Tag::List(values) => Value::Array(values.iter().map(tag_json).collect()),
        Tag::Compound(compound) => compound_json(compound),
        Tag::IntArray(values) => json!(values),
        Tag::LongArray(values) => json!(values),
    }
}
