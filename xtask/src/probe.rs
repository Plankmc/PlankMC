//! The data probe step of `cargo xtask extract-data` (ADR 0013).
//!
//! The vanilla data generator does not report block physics, shapes, light properties, sound
//! types or item ↔ block links. `xtask/probe/DataProbe.java` (Plank's own code) bootstraps the
//! server's registries and asks the game for those facts; this module runs it in an
//! `eclipse-temurin:25-jdk` container against the cached server jar, verifies the output against
//! the generator data already in `data/<version>/` and writes compact, reviewable files:
//!
//! * `block_physics.json`: per block (destroy time, explosion resistance, tool requirement,
//!   replaceable, item, clone item, block entity type, piston reaction, note block instrument,
//!   random offset, the `liquid` property, vanilla class name, the movement floats friction,
//!   speed and jump factors, fall-distance reduction and bounce restitution, the experience a
//!   broken block drops as `{base, draws}`) and, through a table of distinct
//!   state *kinds*, per state (light emission and dampening, occlusion flags, fluid, shape
//!   indices, face sturdiness, legacy `isSolid`, redstone conductor, signal source and analog
//!   output, random ticking, sound type, `dynamic` reasons, the fire block's ignite and burn odds,
//!   `ignitedByLava`, `isSuffocating`, light face set) and per block the next weathering stage.
//! * `block_shapes.json`: distinct box lists (index 0 empty, 1 the full cube), the 16×16 face
//!   occlusion masks (0 empty, 1 full) and the six-mask face sets of conditionally opaque states.
//! * `sound_types.json`: every block sound type with its five sound events.
//! * `item_blocks.json`: per item, its block (block items), crafting remainder and whether it may
//!   be stored inside container items.
//! * `attributes.json` (M10 D44): every attribute with its default, range, `syncable` and
//!   sentiment.
//! * `entity_types.json`: every entity type (dimensions, category, tracking range and update
//!   interval, flags, Spigot's tracking class, Paper's activation type, whether the probe could
//!   build it, the default attribute supplier) and the player's dimensions per pose.
//! * `entity_data.json`: the synched data serializers, every entity class that declares
//!   accessors (parent, `[index, field, serializer, default]` per accessor) and the per-type
//!   default overrides.
//! * `mob_data.json` (M11a): the mob category constants (per-chunk cap, friendly, persistent,
//!   despawn distances), the spawn placement type and heightmap of every entity type that
//!   `SpawnPlacements` registers (the others use `no_restrictions` and `motion_blocking_no_leaves`)
//!   and the ambient, hurt and death sound events of every living type the probe can build.
//! * `mob_effects.json` and `potions.json`: effects (category, colour, blend durations, particle,
//!   sound, attribute modifiers at amplifier 0) and potions (base name, effect instances).
//!
//! Verified here (the extraction fails otherwise): block names, order and state ranges equal
//! `blocks.json`; items equal the item registry; every referenced item, block entity type, fluid
//! and sound event exists; clone items and remainders are plain single items; light values fit in
//! a nibble; occlusion and face occlusion shapes lie on the 1/16 grid (risk R6) and every face
//! shape spans the full block along its own axis. Collision, outline and support shapes are kept
//! as exact coordinates: several of them (chains, bamboo, lily pads, pressure plate and wall
//! sign outlines, the lectern) are not on the 1/16 grid. The entity files follow their
//! registries' order; every referenced attribute, effect, particle and sound exists; synched data
//! indices continue their parent class's without gaps and every default fits its serializer;
//! experience draws are positive bounds.
//!
//! The same step (M9b, D36) runs `xtask/probe/ClimateCases.java`, which prints the climate
//! vectors Plank's environment port is tested against; its output is checked here ([`climate`])
//! and staged as `target/fixture-staging/m9b/climate/climate_cases.txt` for `cargo xtask fixtures
//! extract` (the committed copy is `tests/fixtures/26.3/m9b/climate_cases.txt`). It also writes
//! `context_providers.json` from the jar's data pack ([`crate::extract::context_providers`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value, json};
use sha1::{Digest, Sha1};

use crate::extract::read_json;
use crate::util::{self, workspace_root};

const JDK_IMAGE: &str = "eclipse-temurin:25-jdk";

/// The probe source, relative to the workspace root.
const PROBE_SOURCE: &str = "xtask/probe/DataProbe.java";

/// The climate probe source, relative to the workspace root.
const CLIMATE_SOURCE: &str = "xtask/probe/ClimateCases.java";

/// The map colour probe source, relative to the workspace root.
const MAP_COLORS_SOURCE: &str = "xtask/probe/MapColors.java";

/// Where the climate cases are staged, relative to the workspace root.
const CLIMATE_STAGING: &str = "target/fixture-staging/m9b/climate/climate_cases.txt";

/// The committed climate cases, relative to the workspace root.
#[cfg(test)]
const CLIMATE_FIXTURE: &str = "tests/fixtures/26.3/m9b/climate_cases.txt";

/// Committed outputs.
pub const PHYSICS_FILE: &str = "block_physics.json";
pub const SHAPES_FILE: &str = "block_shapes.json";
pub const SOUNDS_FILE: &str = "sound_types.json";
pub const ITEMS_FILE: &str = "item_blocks.json";
pub const ATTRIBUTES_FILE: &str = "attributes.json";
pub const ENTITY_TYPES_FILE: &str = "entity_types.json";
pub const ENTITY_DATA_FILE: &str = "entity_data.json";
pub const MOB_DATA_FILE: &str = "mob_data.json";
pub const MOB_EFFECTS_FILE: &str = "mob_effects.json";
pub const POTIONS_FILE: &str = "potions.json";
pub const MAP_COLORS_FILE: &str = "map_colors.json";

/// Field names of a state kind, in the order `block_physics.json` lists them.
pub const STATE_FIELDS: &[&str] = &[
    "emission",
    "dampening",
    "can_occlude",
    "use_shape_for_light_occlusion",
    "propagates_skylight_down",
    "solid_render",
    "fluid",
    "fluid_source",
    "fluid_amount",
    "collision",
    "outline",
    "occlusion",
    "support",
    "sturdy",
    "full_collision",
    "solid",
    "conductor",
    "signal_source",
    "analog_output",
    "random_ticks",
    "sound",
    "dynamic",
    "ignite_odds",
    "burn_odds",
    "ignited_by_lava",
    "suffocating",
    "faces",
];

/// Runs the probe (unless its output for the current source is cached) and refreshes the
/// committed files in `out`. `dir` is the version's cache directory (`server.jar`, the
/// bundler's `libraries/`, see [`crate::extract::ensure_server_jar`]).
pub fn run(dir: &Path, version: &str, out: &Path, force: bool) -> Result<()> {
    let raw_path = run_java(dir, version, PROBE_SOURCE, "probe", "probe.json", force)?;
    let raw = read_json(&raw_path)?;
    let data = Inputs::load(out)?;
    let files = convert(&raw, version, &data)?;
    for (name, text) in files {
        util::write_if_changed(&out.join(name), &text)?;
    }

    let climate_path = run_java(
        dir,
        version,
        CLIMATE_SOURCE,
        "climate",
        "climate_cases.txt",
        force,
    )?;
    let climate_text = fs::read_to_string(&climate_path)?;
    let summary = climate::parse(&climate_text).context("checking the climate cases")?;
    ensure!(
        summary.version == version,
        "the climate probe ran against version {}, expected {version}",
        summary.version
    );
    let staged = workspace_root().join(CLIMATE_STAGING);
    if util::write_if_changed(&staged, &climate_text)? {
        eprintln!(
            "climate cases staged in {} (copy them with `cargo xtask fixtures extract`)",
            staged.display()
        );
    }
    eprintln!("climate: {summary}");

    let map_path = run_java(
        dir,
        version,
        MAP_COLORS_SOURCE,
        "map_colors",
        "map_colors.txt",
        force,
    )?;
    let map_text = fs::read_to_string(&map_path)?;
    let colors = map_colors(&map_text).context("checking the map colours")?;
    let json = serde_json::to_string(&colors)?;
    util::write_if_changed(&out.join(MAP_COLORS_FILE), &json)?;
    eprintln!("map colours: {} states", colors.len());

    let inner = crate::extract::extract_inner_jar(dir, version)?;
    crate::extract::context_providers(&inner, out)
}

/// Compiles and runs one of Plank's probe programs (`source`, relative to the workspace root) in
/// Docker. It writes `output` into `<dir>/<name>/`, which is reused while the source is
/// unchanged. Returns the output file.
fn run_java(
    dir: &Path,
    version: &str,
    source: &str,
    name: &str,
    output: &str,
    force: bool,
) -> Result<PathBuf> {
    let source = stage_probe_source(&workspace_root().join(source), version)?;
    let source_hash = probe_source_hash(source.parent().context("staged probe folder")?)?;
    let probe_dir = dir.join(name);
    let raw = probe_dir.join(output);
    let stamp = probe_dir.join(format!("{name}.sha1"));
    if !force && raw.exists() && fs::read_to_string(&stamp).ok().as_deref() == Some(&source_hash) {
        eprintln!("Using cached {name} output in {}", raw.display());
        return Ok(raw);
    }

    run_java_uncached(dir, version, &source, &probe_dir, output, &[])?;
    fs::write(&stamp, &source_hash)?;
    Ok(raw)
}

/// Copies a probe program and the companions of `version` into `target/probe-src/<name>-<version>`
/// and returns the probe's path there.
///
/// A probe class whose superclass constructor differs between the supported versions exists once
/// per version under `xtask/probe/version/<version>/<probe>/`; staging only the matching one lets
/// the Java source launcher compile a program that fits the server jar.
fn stage_probe_source(source: &Path, version: &str) -> Result<PathBuf> {
    let parent = source.parent().context("probe source folder")?;
    let file_name = source.file_name().context("probe source file")?;
    let name = source
        .file_stem()
        .context("probe source file stem")?
        .to_string_lossy();
    let staged = workspace_root()
        .join("target")
        .join("probe-src")
        .join(format!("{name}-{version}"));
    if staged.exists() {
        fs::remove_dir_all(&staged)?;
    }
    fs::create_dir_all(&staged)?;
    fs::copy(source, staged.join(file_name))?;
    let version_dir = parent.join("version").join(version).join(&*name);
    if version_dir.is_dir() {
        for entry in fs::read_dir(&version_dir)? {
            let entry = entry?;
            if entry.file_type()?.is_file() {
                fs::copy(entry.path(), staged.join(entry.file_name()))?;
            }
        }
    }
    Ok(staged.join(file_name))
}

/// SHA-1 over a staged probe program: every file's name and bytes, in name order.
fn probe_source_hash(dir: &Path) -> Result<String> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            files.push(entry.file_name());
        }
    }
    files.sort();
    let mut hasher = Sha1::new();
    for file in files {
        hasher.update(file.to_string_lossy().as_bytes());
        hasher.update(fs::read(dir.join(&file))?);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Runs one of Plank's probes against a cached server jar without the data probe or a cache
/// stamp: the caller supplies the output folder.
pub fn run_standalone(
    version: &str,
    source: &str,
    output: &str,
    properties: &[String],
) -> Result<PathBuf> {
    let dir = crate::extract::ensure_server_jar(version)?;
    extract_libraries(&dir.join("server.jar"), &dir.join("libraries"))?;
    let source = stage_probe_source(&workspace_root().join(source), version)?;
    let probe_dir = dir.join("standalone");
    if probe_dir.exists() {
        fs::remove_dir_all(&probe_dir)?;
    }
    fs::create_dir_all(&probe_dir)?;
    run_java_uncached(&dir, version, &source, &probe_dir, output, properties)
}

/// Writes the bundler jar's `META-INF/libraries` entries under `dest` (the data generator
/// normally unpacks them; a standalone probe needs them without a generator run).
fn extract_libraries(bundler: &Path, dest: &Path) -> Result<()> {
    if dest.is_dir() && fs::read_dir(dest)?.next().is_some() {
        return Ok(());
    }
    let mut archive = zip::ZipArchive::new(fs::File::open(bundler)?)?;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let Some(path) = entry.enclosed_name() else {
            continue;
        };
        let Some(relative) = path
            .strip_prefix("META-INF")
            .ok()
            .and_then(|path| path.strip_prefix("libraries").ok())
        else {
            continue;
        };
        if relative.as_os_str().is_empty() {
            continue;
        }
        let target = dest.join(relative);
        if entry.is_dir() {
            fs::create_dir_all(&target)?;
        } else {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut file = fs::File::create(&target)?;
            std::io::copy(&mut entry, &mut file)?;
        }
    }
    Ok(())
}

/// The body of a probe run: classpath, Docker and the output file.
fn run_java_uncached(
    dir: &Path,
    version: &str,
    source: &Path,
    probe_dir: &Path,
    output: &str,
    properties: &[String],
) -> Result<PathBuf> {
    let raw = probe_dir.join(output);
    let inner = crate::extract::extract_inner_jar(dir, version)?;
    let libraries = dir.join("libraries");
    ensure!(
        libraries.is_dir(),
        "{} is missing: run `cargo xtask extract-data --force` once (the generator run unpacks \
         the server's libraries)",
        libraries.display()
    );
    let mut classpath = vec![format!(
        "/work/{}",
        inner
            .strip_prefix(dir)?
            .to_string_lossy()
            .replace('\\', "/")
    )];
    let mut jars = Vec::new();
    collect_jars(&libraries, &mut jars)?;
    jars.sort();
    for jar in jars {
        let rel = jar.strip_prefix(dir)?.to_string_lossy().replace('\\', "/");
        classpath.push(format!("/work/{rel}"));
    }

    if probe_dir.exists() {
        fs::remove_dir_all(probe_dir)?;
    }
    fs::create_dir_all(probe_dir)?;
    let probe_src_dir = source.parent().context("probe source folder")?;
    let file_name = source
        .file_name()
        .context("probe source file")?
        .to_string_lossy()
        .into_owned();
    let mut docker = Command::new("docker");
    docker.args(["run", "--rm"]);
    // Run as the calling user so the output (and the server's logs) are not owned by root.
    #[cfg(unix)]
    {
        let uid = util::output(Command::new("id").arg("-u"))?;
        let gid = util::output(Command::new("id").arg("-g"))?;
        docker
            .arg("--user")
            .arg(format!("{}:{}", uid.trim(), gid.trim()));
    }
    let mut java_args: Vec<String> = properties
        .iter()
        .map(|property| format!("-D{property}"))
        .collect();
    java_args.extend(
        [
            "-Xmx3G",
            "--add-opens",
            "java.base/java.lang=ALL-UNNAMED",
            "-cp",
        ]
        .map(str::to_owned),
    );
    util::run(
        docker
            .arg("-v")
            .arg(util::docker_volume(dir, "/work", true))
            .arg("-v")
            .arg(util::docker_volume(probe_src_dir, "/probe", true))
            .arg("-v")
            .arg(util::docker_volume(probe_dir, "/out", false))
            // The server logs to `logs/` under the working directory.
            .args(["-w", "/out", JDK_IMAGE, "java"])
            .args(&java_args)
            .arg(classpath.join(":"))
            .arg(format!("/probe/{file_name}"))
            .arg(format!("/out/{output}")),
    )?;
    ensure!(raw.exists(), "{file_name} wrote no output");
    Ok(raw)
}

/// Parses `MapColors` output (`block <name> <first state> <colours...>` lines, then
/// `states <count>`) into the flat per-state colour array, checking that the blocks cover the
/// states contiguously and that every colour is a `MapColor` id.
fn map_colors(text: &str) -> Result<Vec<u8>> {
    let mut colors = Vec::new();
    let mut expected = None;
    for line in text.lines() {
        if let Some(count) = line.strip_prefix("states ") {
            expected = Some(count.trim().parse::<usize>()?);
        } else if let Some(rest) = line.strip_prefix("block ") {
            let mut parts = rest.split(' ');
            let name = parts.next().context("block name")?;
            let first: usize = parts.next().context("first state")?.parse()?;
            ensure!(
                first == colors.len(),
                "{name}: starts at state {first} with {} colours before it",
                colors.len()
            );
            for colour in parts {
                let colour: u8 = colour.parse()?;
                ensure!(
                    colour < 64,
                    "{name}: map colour {colour} is not a MapColor id"
                );
                colors.push(colour);
            }
        } else if !line.is_empty() {
            bail!("unexpected map colour line: {line}");
        }
    }
    ensure!(
        expected == Some(colors.len()),
        "the map colour probe listed {} states, its header says {expected:?}",
        colors.len()
    );
    ensure!(
        !colors.is_empty(),
        "the map colour probe printed no colours"
    );
    Ok(colors)
}

fn collect_jars(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            collect_jars(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "jar") {
            out.push(path);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Verification and compaction
// ---------------------------------------------------------------------------------------------

/// The generator data the probe output is checked against.
struct Inputs {
    /// `(name, first state, state count)` in registry order.
    blocks: Vec<(String, u64, u64)>,
    registries: BTreeMap<String, BTreeSet<String>>,
    /// Every static registry's entries in id order.
    entries: BTreeMap<String, Vec<String>>,
    items: Vec<String>,
}

impl Inputs {
    fn load(out: &Path) -> Result<Self> {
        let blocks_json = read_json(&out.join("blocks.json"))?;
        let mut blocks = Vec::new();
        for block in blocks_json.as_array().context("blocks.json")? {
            let count: u64 = block["properties"]
                .as_array()
                .context("properties")?
                .iter()
                .map(|p| p[1].as_array().map_or(0, |v| v.len() as u64))
                .product();
            blocks.push((
                block["name"].as_str().context("name")?.to_owned(),
                block["first"].as_u64().context("first")?,
                count,
            ));
        }
        let registries_json = read_json(&out.join("registries.json"))?;
        let mut registries = BTreeMap::new();
        let mut ordered = BTreeMap::new();
        let mut items = Vec::new();
        for (name, registry) in registries_json.as_object().context("registries.json")? {
            let entries: Vec<String> = registry["entries"]
                .as_array()
                .context("entries")?
                .iter()
                .map(|e| e.as_str().map(str::to_owned).context("entry"))
                .collect::<Result<_>>()?;
            if name == "minecraft:item" {
                items.clone_from(&entries);
            }
            ordered.insert(name.clone(), entries.clone());
            registries.insert(name.clone(), entries.into_iter().collect());
        }
        Ok(Self {
            blocks,
            registries,
            entries: ordered,
            items,
        })
    }

    /// Checks that `names` lists `registry` in id order.
    fn check_order(&self, registry: &str, names: &[&str]) -> Result<()> {
        let entries = self
            .entries
            .get(registry)
            .with_context(|| format!("{registry} missing from registries.json"))?;
        ensure!(
            names.len() == entries.len() && names.iter().zip(entries).all(|(a, b)| a == b),
            "the probe lists {registry} differently from registries.json"
        );
        Ok(())
    }

    fn check(&self, registry: &str, entry: &str) -> Result<()> {
        ensure!(
            self.registries
                .get(registry)
                .is_some_and(|r| r.contains(entry)),
            "{entry} is not in {registry}"
        );
        Ok(())
    }
}

/// A face of a block, in vanilla's `Direction` order.
const FACES: [&str; 6] = ["down", "up", "north", "south", "west", "east"];

/// Converts the raw probe output into the committed files `(name, text)`.
#[allow(
    clippy::too_many_lines,
    reason = "verification and output of four files, in order"
)]
fn convert(raw: &Value, version: &str, data: &Inputs) -> Result<Vec<(&'static str, String)>> {
    ensure!(
        raw["version"].as_str() == Some(version),
        "probe ran against version {}, expected {version}",
        raw["version"]
    );
    let raw_shapes = raw["shapes"].as_array().context("shapes")?;
    let sounds = sound_types(raw, data)?;
    let mut shapes = ShapeTable::new();
    let mut kinds: Vec<Value> = Vec::new();
    let mut kind_ids: HashMap<String, usize> = HashMap::new();
    let mut dynamic: BTreeMap<String, u64> = BTreeMap::new();
    // Blocks whose conductor answer differs from `isCollisionShapeFullBlock` in some state.
    let mut conductor_overrides: BTreeSet<String> = BTreeSet::new();

    let experience = block_experience(raw, data)?;
    let blocks = raw["blocks"].as_array().context("blocks")?;
    ensure!(
        blocks.len() == data.blocks.len(),
        "probe reports {} blocks, blocks.json has {}",
        blocks.len(),
        data.blocks.len()
    );
    let mut out_blocks = Vec::new();
    for (block, (name, first, count)) in blocks.iter().zip(&data.blocks) {
        ensure!(
            block["name"].as_str() == Some(name),
            "probe block {} where blocks.json has {name}",
            block["name"]
        );
        ensure!(
            block["first_state"].as_u64() == Some(*first),
            "{name}: first state differs from blocks.json"
        );
        let states = block["states"].as_array().context("states")?;
        ensure!(
            states.len() as u64 == *count,
            "{name}: {} states, blocks.json has {count}",
            states.len()
        );
        let mut state_kinds = Vec::with_capacity(states.len());
        for (index, state) in states.iter().enumerate() {
            ensure!(
                state["id"].as_u64() == Some(first + index as u64),
                "{name}: state ids are not contiguous"
            );
            let kind = state_kind(name, state, raw_shapes, &mut shapes, sounds.len())?;
            let flags = state["dynamic"].as_u64().context("dynamic")?;
            if flags != 0 {
                *dynamic.entry(name.clone()).or_default() |= flags;
            }
            if state["conductor"] != state["full_collision"] {
                conductor_overrides.insert(name.clone());
            }
            let key = serde_json::to_string(&kind)?;
            let id = *kind_ids.entry(key).or_insert_with(|| {
                kinds.push(kind);
                kinds.len() - 1
            });
            state_kinds.push(id);
        }
        out_blocks.push(block_entry(
            name,
            block,
            data,
            &state_kinds,
            experience.get(name.as_str()),
        )?);
    }

    let total: u64 = data.blocks.iter().map(|b| b.2).sum();
    let mut text = String::from("{\n\"state_count\": ");
    text.push_str(&total.to_string());
    text.push_str(",\n\"state_fields\": ");
    text.push_str(&serde_json::to_string(STATE_FIELDS)?);
    push_lines(&mut text, "kinds", &kinds)?;
    push_lines(&mut text, "blocks", &out_blocks)?;
    text.push_str("\n}\n");
    let physics = text;

    let mut text = String::from("{");
    let shape_lines: Vec<Value> = shapes.shapes.iter().map(|s| json!(s)).collect();
    push_lines_first(&mut text, "shapes", &shape_lines)?;
    let masks: Vec<Value> = shapes.masks.iter().map(|m| json!(mask_hex(m))).collect();
    push_lines(&mut text, "face_masks", &masks)?;
    let sets: Vec<Value> = shapes.sets.iter().map(|s| json!(s)).collect();
    push_lines(&mut text, "face_sets", &sets)?;
    text.push_str("\n}\n");
    let shapes_text = text;

    let mut text = String::new();
    push_array(&mut text, &sounds)?;
    let sounds_text = text;

    let items = item_blocks(raw, data)?;
    let mut text = String::new();
    push_array(&mut text, &items)?;
    let items_text = text;

    let attributes = attributes(raw, data)?;
    let mut attributes_text = String::new();
    push_array(&mut attributes_text, &attributes)?;
    let (types, poses, data_classes) = entity_types(raw, data, &attributes)?;
    let mut text = String::from("{");
    push_lines_first(&mut text, "types", &types)?;
    text.push_str(",\n\"player_poses\": ");
    text.push_str(&serde_json::to_string(&poses)?);
    text.push_str("\n}\n");
    let entity_types_text = text;
    let entity_data_text = entity_data(raw, data, &types, &data_classes)?;
    let mob_data_text = mob_data(raw, data, &types)?;
    let effects = mob_effects(raw, data)?;
    let mut effects_text = String::new();
    push_array(&mut effects_text, &effects)?;
    let potions = potions(raw, data)?;
    let mut potions_text = String::new();
    push_array(&mut potions_text, &potions)?;
    eprintln!(
        "probe: {} attributes, {} entity types ({} entity data classes), {} mob effects, {} \
         potions, {} blocks dropping experience",
        attributes.len(),
        types.len(),
        data_classes.len(),
        effects.len(),
        potions.len(),
        experience.len()
    );

    eprintln!(
        "probe: {} blocks, {total} states in {} kinds, {} shapes, {} face masks, {} face sets, \
         {} sound types, {} items",
        out_blocks.len(),
        kinds.len(),
        shapes.shapes.len(),
        shapes.masks.len(),
        shapes.sets.len(),
        sounds.len(),
        items.len()
    );
    eprintln!("probe: blocks with dynamic shapes (port by hand):");
    for (name, flags) in &dynamic {
        eprintln!("  {name}: {}", dynamic_reasons(*flags));
    }
    eprintln!(
        "probe: redstone conductor differs from the full collision test (overrides) for: {}",
        conductor_overrides
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    );

    Ok(vec![
        (PHYSICS_FILE, physics),
        (SHAPES_FILE, shapes_text),
        (SOUNDS_FILE, sounds_text),
        (ITEMS_FILE, items_text),
        (ATTRIBUTES_FILE, attributes_text),
        (ENTITY_TYPES_FILE, entity_types_text),
        (ENTITY_DATA_FILE, entity_data_text),
        (MOB_DATA_FILE, mob_data_text),
        (MOB_EFFECTS_FILE, effects_text),
        (POTIONS_FILE, potions_text),
    ])
}

fn dynamic_reasons(flags: u64) -> String {
    let mut out = Vec::new();
    for (bit, reason) in [
        (1, "dynamic shape"),
        (2, "random offset"),
        (4, "reads the level (shape or conductor)"),
        (8, "depends on the entity"),
    ] {
        if flags & bit != 0 {
            out.push(reason);
        }
    }
    out.join(", ")
}

fn block_entry(
    name: &str,
    block: &Value,
    data: &Inputs,
    states: &[usize],
    experience: Option<&Value>,
) -> Result<Value> {
    let item = block["item"].as_str().context("item")?;
    data.check("minecraft:item", item)?;
    let clone = block["clone_item"].as_str().context("clone_item")?;
    data.check("minecraft:item", clone)?;
    let clone_count = block["clone_count"].as_u64().context("clone_count")?;
    ensure!(
        clone_count == u64::from(clone != "minecraft:air"),
        "{name}: clone stack of {clone_count} {clone}"
    );
    ensure!(
        block["clone_has_data"] == false,
        "{name}: the clone item carries components"
    );
    if let Some(be) = block["block_entity"].as_str() {
        data.check("minecraft:block_entity_type", be)?;
    }
    let float = |key: &str| -> Result<f64> {
        let v = block[key]
            .as_f64()
            .with_context(|| format!("{name}.{key}"))?;
        ensure!(v.is_finite(), "{name}.{key} is not finite");
        Ok(v)
    };
    let offset = block["offset"].as_str().context("offset")?;
    ensure!(
        ["none", "xz", "xyz"].contains(&offset),
        "{name}: offset {offset}"
    );
    let push = block["push_reaction"].as_str().context("push_reaction")?;
    ensure!(
        ["push_pull", "push", "popped", "immoveable", "ignore_entity"].contains(&push),
        "{name}: push reaction {push}"
    );
    let mut out = Map::new();
    out.insert("name".into(), json!(name));
    out.insert("class".into(), block["class"].clone());
    out.insert("destroy_time".into(), json!(float("destroy_time")?));
    out.insert(
        "explosion_resistance".into(),
        json!(float("explosion_resistance")?),
    );
    for key in [
        "requires_correct_tool",
        "replaceable",
        "dynamic_shape",
        "liquid",
    ] {
        let value = block[key]
            .as_bool()
            .with_context(|| format!("{name}.{key}"))?;
        out.insert(key.into(), json!(value));
    }
    out.insert("item".into(), json!(item));
    out.insert("clone_item".into(), json!(clone));
    out.insert("block_entity".into(), block["block_entity"].clone());
    out.insert("push_reaction".into(), json!(push));
    out.insert("instrument".into(), block["instrument"].clone());
    out.insert("offset".into(), json!(offset));
    out.insert(
        "max_horizontal_offset".into(),
        json!(float("max_horizontal_offset")?),
    );
    out.insert(
        "max_vertical_offset".into(),
        json!(float("max_vertical_offset")?),
    );
    let weathering_next = &block["weathering_next"];
    if let Some(next) = weathering_next.as_str() {
        ensure!(
            data.blocks.iter().any(|b| b.0 == next) && next != name,
            "{name}: weathering stage {next} is not another block"
        );
    } else {
        ensure!(weathering_next.is_null(), "{name}: weathering_next");
    }
    out.insert("weathering_next".into(), weathering_next.clone());
    for key in [
        "friction",
        "speed_factor",
        "jump_factor",
        "fall_distance_reduction",
        "bounce_restitution",
    ] {
        out.insert(key.into(), json!(float(key)?));
    }
    out.insert(
        "experience".into(),
        experience.cloned().unwrap_or(Value::Null),
    );
    out.insert("states".into(), json!(states));
    Ok(Value::Object(out))
}

/// One state as a positional array in [`STATE_FIELDS`] order, with shapes renumbered.
#[allow(
    clippy::too_many_lines,
    reason = "checks and outputs every state field, in order"
)]
fn state_kind(
    name: &str,
    state: &Value,
    raw_shapes: &[Value],
    shapes: &mut ShapeTable,
    sound_count: usize,
) -> Result<Value> {
    let id = state["id"].as_u64().context("id")?;
    let ctx = || format!("{name} (state {id})");
    let nibble = |key: &str| -> Result<u64> {
        let v = state[key]
            .as_u64()
            .with_context(|| format!("{}: {key}", ctx()))?;
        ensure!(v <= 15, "{}: {key} {v} out of range", ctx());
        Ok(v)
    };
    let flag = |key: &str| -> Result<bool> {
        state[key]
            .as_bool()
            .with_context(|| format!("{}: {key}", ctx()))
    };
    let emission = nibble("emission")?;
    let dampening = nibble("dampening")?;
    let can_occlude = flag("can_occlude")?;
    let use_shape = flag("use_shape_for_light_occlusion")?;

    let fluid = state["fluid"].as_str().context("fluid")?;
    let fluid = match fluid {
        "minecraft:empty" => "empty",
        "minecraft:water" => "water",
        "minecraft:flowing_water" => "flowing_water",
        "minecraft:lava" => "lava",
        "minecraft:flowing_lava" => "flowing_lava",
        other => bail!("{}: unknown fluid {other}", ctx()),
    };
    let amount = state["fluid_amount"].as_u64().context("fluid_amount")?;
    ensure!(amount <= 8, "{}: fluid amount {amount}", ctx());

    let mut shape = |key: &str, grid: bool| -> Result<usize> {
        let index = state[key].as_u64().context("shape index")?;
        let boxes = raw_shapes
            .get(usize::try_from(index)?)
            .with_context(|| format!("{}: {key} shape {index} missing", ctx()))?;
        shapes
            .shape(boxes, grid)
            .with_context(|| format!("{}: {key} shape", ctx()))
    };
    let collision = shape("collision", false)?;
    let outline = shape("outline", false)?;
    let occlusion = shape("occlusion", true)?;
    let support = shape("support", false)?;

    let sturdy = state["sturdy"].as_u64().context("sturdy")?;
    ensure!(sturdy < 1 << 18, "{}: sturdy bits {sturdy:#x}", ctx());
    let sound = state["sound"].as_u64().context("sound")?;
    ensure!(
        usize::try_from(sound)? < sound_count,
        "{}: sound type {sound}",
        ctx()
    );

    let odds = |key: &str| -> Result<u64> {
        let v = state[key]
            .as_u64()
            .with_context(|| format!("{}: {key}", ctx()))?;
        ensure!(v <= 255, "{}: {key} {v} out of range", ctx());
        Ok(v)
    };
    let ignite_odds = odds("ignite_odds")?;
    let burn_odds = odds("burn_odds")?;

    let faces = match state.get("faces") {
        None => {
            ensure!(
                !(can_occlude && use_shape),
                "{}: conditionally opaque state without faces",
                ctx()
            );
            Value::Null
        }
        Some(list) => {
            ensure!(
                can_occlude && use_shape,
                "{}: faces reported for a state that is not conditionally opaque",
                ctx()
            );
            let list = list.as_array().context("faces")?;
            ensure!(list.len() == 6, "{}: {} faces", ctx(), list.len());
            let mut set = [0usize; 6];
            for (face, (slot, index)) in set.iter_mut().zip(list).enumerate() {
                let index = usize::try_from(index.as_u64().context("face index")?)?;
                let boxes = raw_shapes.get(index).context("face shape missing")?;
                *slot = shapes
                    .face_mask(boxes, face)
                    .with_context(|| format!("{}: {} face", ctx(), FACES[face]))?;
            }
            json!(shapes.face_set(set))
        }
    };

    Ok(json!([
        emission,
        dampening,
        can_occlude,
        use_shape,
        flag("propagates_skylight_down")?,
        flag("solid_render")?,
        fluid,
        flag("fluid_source")?,
        amount,
        collision,
        outline,
        occlusion,
        support,
        sturdy,
        flag("full_collision")?,
        flag("solid")?,
        flag("conductor")?,
        flag("signal_source")?,
        flag("analog_output")?,
        flag("random_ticks")?,
        sound,
        state["dynamic"].as_u64().context("dynamic")?,
        ignite_odds,
        burn_odds,
        flag("ignited_by_lava")?,
        flag("suffocating")?,
        faces
    ]))
}

/// Distinct shapes, face masks and face sets, numbered in first-use order after the fixed
/// entries (shape 0 empty, 1 full cube; mask 0 empty, 1 full).
struct ShapeTable {
    shapes: Vec<Vec<[f64; 6]>>,
    shape_ids: HashMap<String, usize>,
    masks: Vec<[u64; 4]>,
    mask_ids: HashMap<[u64; 4], usize>,
    sets: Vec<[usize; 6]>,
    set_ids: HashMap<[usize; 6], usize>,
}

impl ShapeTable {
    fn new() -> Self {
        let mut table = Self {
            shapes: Vec::new(),
            shape_ids: HashMap::new(),
            masks: Vec::new(),
            mask_ids: HashMap::new(),
            sets: Vec::new(),
            set_ids: HashMap::new(),
        };
        table.insert_shape(Vec::new());
        table.insert_shape(vec![[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]);
        table.insert_mask([0; 4]);
        table.insert_mask([u64::MAX; 4]);
        table
    }

    fn insert_shape(&mut self, boxes: Vec<[f64; 6]>) -> usize {
        let key = format!("{boxes:?}");
        *self.shape_ids.entry(key).or_insert_with(|| {
            self.shapes.push(boxes);
            self.shapes.len() - 1
        })
    }

    fn insert_mask(&mut self, mask: [u64; 4]) -> usize {
        *self.mask_ids.entry(mask).or_insert_with(|| {
            self.masks.push(mask);
            self.masks.len() - 1
        })
    }

    /// The index of a raw box list; `grid` requires every coordinate on the 1/16 grid.
    fn shape(&mut self, raw: &Value, grid: bool) -> Result<usize> {
        let boxes = parse_boxes(raw)?;
        if grid {
            for b in &boxes {
                for v in b {
                    ensure!(on_grid(*v), "coordinate {v} is not a multiple of 1/16 (R6)");
                }
            }
        }
        Ok(self.insert_shape(boxes))
    }

    /// The mask index of one face occlusion shape; `face` is the vanilla direction ordinal.
    fn face_mask(&mut self, raw: &Value, face: usize) -> Result<usize> {
        let boxes = parse_boxes(raw)?;
        let axis = [1, 1, 2, 2, 0, 0][face];
        // The two in-face axes (u, v): Y faces use (x, z), Z faces (x, y), X faces (z, y).
        let (u, v) = [(0, 2), (0, 2), (0, 1), (0, 1), (2, 1), (2, 1)][face];
        let mut mask = [0u64; 4];
        for b in &boxes {
            for coord in b {
                ensure!(
                    on_grid(*coord),
                    "coordinate {coord} is not a multiple of 1/16 (R6)"
                );
            }
            #[allow(clippy::float_cmp, reason = "grid coordinates are exact")]
            let spans = b[axis] == 0.0 && b[axis + 3] == 1.0;
            ensure!(
                spans,
                "face box {b:?} does not span the block along its axis"
            );
            let cells = |lo: f64, hi: f64| -> Result<std::ops::Range<usize>> {
                ensure!(
                    (0.0..=1.0).contains(&lo) && (0.0..=1.0).contains(&hi),
                    "face box {b:?} leaves the block"
                );
                Ok(sixteenths(lo)..sixteenths(hi))
            };
            for row in cells(b[v], b[v + 3])? {
                for col in cells(b[u], b[u + 3])? {
                    let bit = row * 16 + col;
                    mask[bit / 64] |= 1 << (bit % 64);
                }
            }
        }
        Ok(self.insert_mask(mask))
    }

    fn face_set(&mut self, set: [usize; 6]) -> usize {
        *self.set_ids.entry(set).or_insert_with(|| {
            self.sets.push(set);
            self.sets.len() - 1
        })
    }
}

fn parse_boxes(raw: &Value) -> Result<Vec<[f64; 6]>> {
    raw.as_array()
        .context("box list")?
        .iter()
        .map(|b| {
            let b = b.as_array().context("box")?;
            ensure!(b.len() == 6, "box with {} coordinates", b.len());
            let mut out = [0.0; 6];
            for (slot, v) in out.iter_mut().zip(b) {
                // `+ 0.0` turns a negative zero into zero, so equal shapes share one entry.
                *slot = v.as_f64().context("coordinate")? + 0.0;
                ensure!(slot.is_finite(), "coordinate is not finite");
            }
            Ok(out)
        })
        .collect()
}

fn on_grid(v: f64) -> bool {
    (v * 16.0).fract() == 0.0
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn sixteenths(v: f64) -> usize {
    (v * 16.0) as usize
}

/// A face mask as 64 hex digits: the four 64-bit words, lowest first, each big-endian.
fn mask_hex(mask: &[u64; 4]) -> String {
    let mut out = String::with_capacity(64);
    for word in mask {
        let _ = write!(out, "{word:016x}");
    }
    out
}

fn sound_types(raw: &Value, data: &Inputs) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    let mut names = BTreeSet::new();
    for sound in raw["sound_types"].as_array().context("sound_types")? {
        let name = sound["name"].as_str().context("sound type name")?;
        ensure!(names.insert(name), "duplicate sound type {name}");
        let mut entry = Map::new();
        entry.insert("name".into(), json!(name));
        for key in ["volume", "pitch"] {
            let v = sound[key].as_f64().context("volume/pitch")?;
            entry.insert(key.into(), json!(v));
        }
        for key in ["break", "step", "place", "hit", "fall"] {
            let event = sound[key].as_str().context("sound event")?;
            // 26.4's block sound sets have optional events; "" means the set has none.
            if !event.is_empty() {
                data.check("minecraft:sound_event", event)?;
            }
            entry.insert(key.into(), json!(event));
        }
        out.push(Value::Object(entry));
    }
    Ok(out)
}

fn item_blocks(raw: &Value, data: &Inputs) -> Result<Vec<Value>> {
    let items = raw["items"].as_array().context("items")?;
    let names: Vec<&str> = items
        .iter()
        .map(|i| i["name"].as_str().context("item name"))
        .collect::<Result<_>>()?;
    ensure!(
        names == data.items.iter().map(String::as_str).collect::<Vec<_>>(),
        "probe items differ from the item registry"
    );
    let mut out = Vec::new();
    for (item, name) in items.iter().zip(names) {
        let block = &item["block"];
        if let Some(block) = block.as_str() {
            ensure!(
                data.blocks.iter().any(|b| b.0 == block),
                "{name}: unknown block {block}"
            );
        }
        let remainder = match &item["remainder"] {
            Value::Null => Value::Null,
            r => {
                let id = r["item"].as_str().context("remainder item")?;
                data.check("minecraft:item", id)?;
                ensure!(
                    r["count"] == 1 && r["has_data"] == false,
                    "{name}: remainder is not a plain single item"
                );
                json!(id)
            }
        };
        out.push(json!({
            "name": name,
            "block": block,
            "remainder": remainder,
            "fits_inside_container_items": item["fits_inside_container_items"]
                .as_bool()
                .context("fits_inside_container_items")?,
        }));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Entity facts (M10, D12 and D44)
// ---------------------------------------------------------------------------------------------

/// A finite number of `value[key]`.
fn number(value: &Value, key: &str, what: &str) -> Result<f64> {
    let v = value[key]
        .as_f64()
        .with_context(|| format!("{what}: {key}"))?;
    ensure!(v.is_finite(), "{what}: {key} is not finite");
    Ok(v)
}

/// A boolean `value[key]`.
fn boolean(value: &Value, key: &str, what: &str) -> Result<bool> {
    value[key]
        .as_bool()
        .with_context(|| format!("{what}: {key}"))
}

/// A string `value[key]`.
fn string<'a>(value: &'a Value, key: &str, what: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .with_context(|| format!("{what}: {key}"))
}

/// The blocks that drop experience when broken, by name: `{"base", "draws"}` (the amount is
/// `base` plus one `nextInt(bound)` per draw, in order).
fn block_experience(raw: &Value, data: &Inputs) -> Result<BTreeMap<String, Value>> {
    let mut out = BTreeMap::new();
    for entry in raw["block_experience"]
        .as_array()
        .context("block_experience")?
    {
        let name = string(entry, "name", "block experience")?;
        ensure!(
            data.blocks.iter().any(|b| b.0 == name),
            "experience for unknown block {name}"
        );
        let base = entry["base"].as_u64().context("experience base")?;
        let draws: Vec<u64> = entry["draws"]
            .as_array()
            .context("experience draws")?
            .iter()
            .map(|d| d.as_u64().filter(|d| (1..=255).contains(d)))
            .collect::<Option<_>>()
            .with_context(|| format!("{name}: experience draw bounds"))?;
        let max = base + draws.iter().map(|d| d - 1).sum::<u64>();
        ensure!(
            max > 0 && max <= 255,
            "{name}: experience {base}..{max} out of range"
        );
        ensure!(
            out.insert(name.to_owned(), json!({"base": base, "draws": draws}))
                .is_none(),
            "{name}: experience listed twice"
        );
    }
    Ok(out)
}

/// `attributes.json`: every attribute in registry order.
fn attributes(raw: &Value, data: &Inputs) -> Result<Vec<Value>> {
    let list = raw["attributes"].as_array().context("attributes")?;
    let names: Vec<&str> = list
        .iter()
        .map(|a| string(a, "name", "attribute"))
        .collect::<Result<_>>()?;
    data.check_order("minecraft:attribute", &names)?;
    let mut out = Vec::new();
    for (attribute, name) in list.iter().zip(names) {
        let default = number(attribute, "default", name)?;
        let min = number(attribute, "min", name)?;
        let max = number(attribute, "max", name)?;
        ensure!(
            min <= default && default <= max,
            "{name}: default {default} outside {min}..{max}"
        );
        let sentiment = string(attribute, "sentiment", name)?;
        ensure!(
            ["positive", "neutral", "negative"].contains(&sentiment),
            "{name}: sentiment {sentiment}"
        );
        out.push(json!({
            "name": name,
            "default": default,
            "min": min,
            "max": max,
            "syncable": boolean(attribute, "syncable", name)?,
            "sentiment": sentiment,
            "translation_key": string(attribute, "translation_key", name)?,
        }));
    }
    Ok(out)
}

/// The Spigot tracking-range classes the probe derives from entity classes.
const TRACKING_CLASSES: [&str; 8] = [
    "none",
    "player",
    "ender_dragon",
    "monster",
    "animal",
    "misc",
    "display",
    "other",
];

/// Paper's activation types.
const ACTIVATION_TYPES: [&str; 7] = [
    "water",
    "flying_monster",
    "villager",
    "monster",
    "animal",
    "raider",
    "misc",
];

/// Vanilla's mob categories (`MobCategory.getName`).
const MOB_CATEGORIES: [&str; 9] = [
    "monster",
    "creature",
    "ambient",
    "axolotls",
    "underground_water_creature",
    "water_creature",
    "water_ambient",
    "misc",
    "unset",
];

/// The spawn placement types of `SpawnPlacementTypes`.
const SPAWN_PLACEMENTS: [&str; 4] = ["NO_RESTRICTIONS", "IN_WATER", "IN_LAVA", "ON_GROUND"];

/// `Heightmap.Types`.
const HEIGHTMAPS: [&str; 6] = [
    "WORLD_SURFACE_WG",
    "WORLD_SURFACE",
    "OCEAN_FLOOR_WG",
    "OCEAN_FLOOR",
    "MOTION_BLOCKING",
    "MOTION_BLOCKING_NO_LEAVES",
];

/// `mob_data.json`: mob categories, spawn placements (registered types only, in entity type
/// registry order) and per-type sounds (living types the probe could build, registry order).
#[allow(
    clippy::too_many_lines,
    reason = "checks and outputs three small tables, in order"
)]
fn mob_data(raw: &Value, data: &Inputs, types: &[Value]) -> Result<String> {
    let order: Vec<&str> = types
        .iter()
        .map(|t| t["name"].as_str().unwrap_or_default())
        .collect();
    let in_order = |name: &str, what: &str| -> Result<usize> {
        order
            .iter()
            .position(|n| *n == name)
            .with_context(|| format!("{what}: unknown entity type {name}"))
    };

    let mut categories = Vec::new();
    for c in raw["mob_categories"].as_array().context("mob_categories")? {
        let name = string(c, "name", "mob category")?;
        ensure!(
            MOB_CATEGORIES.contains(&name),
            "unknown mob category {name}"
        );
        let max = c["max"].as_i64().context("category max")?;
        let despawn = c["despawn_distance"].as_u64().context("despawn_distance")?;
        let no_despawn = c["no_despawn_distance"]
            .as_u64()
            .context("no_despawn_distance")?;
        ensure!(
            no_despawn <= despawn,
            "{name}: no-despawn distance {no_despawn} above despawn distance {despawn}"
        );
        categories.push(json!({
            "name": name,
            "max": max,
            "friendly": boolean(c, "friendly", name)?,
            "persistent": boolean(c, "persistent", name)?,
            "despawn_distance": despawn,
            "no_despawn_distance": no_despawn,
        }));
    }
    ensure!(
        categories.len() == MOB_CATEGORIES.len() - 1,
        "{} mob categories, expected {}",
        categories.len(),
        MOB_CATEGORIES.len() - 1
    );

    let mut placements = Vec::new();
    let mut last = None;
    for p in raw["spawn_placements"]
        .as_array()
        .context("spawn_placements")?
    {
        let name = string(p, "type", "spawn placement")?;
        let at = in_order(name, "spawn placement")?;
        ensure!(
            last < Some(at),
            "spawn placements out of registry order at {name}"
        );
        last = Some(at);
        let placement = string(p, "placement", name)?;
        let heightmap = string(p, "heightmap", name)?;
        ensure!(
            SPAWN_PLACEMENTS.contains(&placement),
            "{name}: placement {placement}"
        );
        ensure!(
            HEIGHTMAPS.contains(&heightmap),
            "{name}: heightmap {heightmap}"
        );
        placements.push(json!({
            "type": name,
            "placement": placement.to_ascii_lowercase(),
            "heightmap": heightmap.to_ascii_lowercase(),
        }));
    }
    ensure!(!placements.is_empty(), "no spawn placements");

    let mut sounds = Vec::new();
    let mut last = None;
    for s in raw["mob_sounds"].as_array().context("mob_sounds")? {
        let name = string(s, "type", "mob sounds")?;
        let at = in_order(name, "mob sounds")?;
        ensure!(
            last < Some(at),
            "mob sounds out of registry order at {name}"
        );
        last = Some(at);
        let mut entry = Map::new();
        entry.insert("type".to_owned(), json!(name));
        for key in ["ambient", "hurt", "death"] {
            match &s[key] {
                Value::Null => entry.insert(key.to_owned(), Value::Null),
                Value::String(event) => {
                    data.check("minecraft:sound_event", event)?;
                    entry.insert(key.to_owned(), json!(event))
                }
                _ => bail!("{name}: {key} is neither null nor a sound event"),
            };
        }
        sounds.push(Value::Object(entry));
    }
    ensure!(!sounds.is_empty(), "no mob sounds");

    eprintln!(
        "probe: {} mob categories, {} spawn placements, {} mobs with sounds",
        categories.len(),
        placements.len(),
        sounds.len()
    );
    let mut text = String::from("{");
    push_lines_first(&mut text, "categories", &categories)?;
    text.push(',');
    push_lines_first(&mut text, "spawn_placements", &placements)?;
    text.push(',');
    push_lines_first(&mut text, "sounds", &sounds)?;
    text.push_str(
        "
}
",
    );
    Ok(text)
}

/// The player poses, in the order `entity_types.json` lists them.
const POSES: [&str; 7] = [
    "standing",
    "sleeping",
    "fall_flying",
    "swimming",
    "spin_attack",
    "crouching",
    "dying",
];

/// `entity_types.json`: every entity type in registry order, the player's pose dimensions and
/// the names of the synched data classes (checked against the types' `data_class`).
#[allow(
    clippy::too_many_lines,
    reason = "checks and outputs every field, in order"
)]
fn entity_types(
    raw: &Value,
    data: &Inputs,
    attributes: &[Value],
) -> Result<(Vec<Value>, Value, Vec<String>)> {
    let classes: Vec<String> = raw["entity_data"]["classes"]
        .as_array()
        .context("entity_data.classes")?
        .iter()
        .map(|c| string(c, "class", "entity data class").map(str::to_owned))
        .collect::<Result<_>>()?;
    let attribute_names: Vec<&str> = attributes
        .iter()
        .map(|a| a["name"].as_str().unwrap_or_default())
        .collect();
    let list = raw["entity_types"].as_array().context("entity_types")?;
    let names: Vec<&str> = list
        .iter()
        .map(|t| string(t, "name", "entity type"))
        .collect::<Result<_>>()?;
    data.check_order("minecraft:entity_type", &names)?;
    let mut out = Vec::new();
    for (entity, name) in list.iter().zip(names) {
        let data_class = string(entity, "data_class", name)?;
        ensure!(
            classes.iter().any(|c| c == data_class),
            "{name}: unknown data class {data_class}"
        );
        let tracking = string(entity, "tracking", name)?;
        ensure!(
            TRACKING_CLASSES.contains(&tracking),
            "{name}: tracking {tracking}"
        );
        let activation = string(entity, "activation", name)?;
        ensure!(
            ACTIVATION_TYPES.contains(&activation),
            "{name}: activation {activation}"
        );
        let category = string(entity, "category", name)?;
        ensure!(
            MOB_CATEGORIES.contains(&category),
            "{name}: category {category}"
        );
        let range = entity["client_tracking_range"]
            .as_u64()
            .filter(|r| *r <= 255)
            .with_context(|| format!("{name}: client_tracking_range"))?;
        let interval = &entity["update_interval"];
        ensure!(
            interval.is_null() || interval.as_u64().is_some_and(|i| i > 0 && i <= 1000),
            "{name}: update interval {interval}"
        );
        let supplier = match &entity["attributes"] {
            Value::Null => Value::Null,
            Value::Array(list) => {
                let mut last = None;
                for pair in list {
                    let attribute = pair[0].as_str().context("supplier attribute")?;
                    let index = attribute_names
                        .iter()
                        .position(|a| *a == attribute)
                        .with_context(|| format!("{name}: unknown attribute {attribute}"))?;
                    ensure!(
                        last.is_none_or(|l| l < index),
                        "{name}: supplier attributes out of registry order"
                    );
                    last = Some(index);
                    let base = pair[1].as_f64().context("supplier base")?;
                    ensure!(base.is_finite(), "{name}: {attribute} base");
                }
                Value::Array(list.clone())
            }
            other => bail!("{name}: attributes {other}"),
        };
        out.push(json!({
            "name": name,
            "class": string(entity, "class", name)?,
            "data_class": data_class,
            "width": number(entity, "width", name)?,
            "height": number(entity, "height", name)?,
            "eye_height": number(entity, "eye_height", name)?,
            "fixed": boolean(entity, "fixed", name)?,
            "category": category,
            "client_tracking_range": range,
            "update_interval": interval,
            "track_deltas": boolean(entity, "track_deltas", name)?,
            "fire_immune": boolean(entity, "fire_immune", name)?,
            "serializable": boolean(entity, "serializable", name)?,
            "summonable": boolean(entity, "summonable", name)?,
            "spawn_far_from_player": boolean(entity, "spawn_far_from_player", name)?,
            "tracking": tracking,
            "activation": activation,
            "built": boolean(entity, "built", name)?,
            "attributes": supplier,
        }));
    }

    let raw_poses = raw["player_poses"].as_object().context("player_poses")?;
    ensure!(
        raw_poses.len() == POSES.len(),
        "player poses: {} listed",
        raw_poses.len()
    );
    let mut poses = Map::new();
    for pose in POSES {
        let dims = raw_poses
            .get(pose)
            .and_then(Value::as_array)
            .filter(|d| d.len() == 3 && d.iter().all(Value::is_f64))
            .with_context(|| format!("player pose {pose}"))?;
        poses.insert(pose.into(), Value::Array(dims.clone()));
    }
    Ok((out, Value::Object(poses), classes))
}

/// Whether a synched data default fits its serializer (the primitive ones; the others are
/// checked for shape by the code generator's encoding).
fn default_fits(serializer: &str, value: &Value) -> bool {
    match serializer {
        "byte" => value.as_i64().is_some_and(|v| i8::try_from(v).is_ok()),
        "int" => value.as_i64().is_some_and(|v| i32::try_from(v).is_ok()),
        "long" => value.is_i64(),
        "float" => value.is_number(),
        "boolean" => value.is_boolean(),
        "string" => value.is_string(),
        "optional_unsigned_int" => value.is_null() || value.is_u64(),
        "block_state" => value["state"].is_u64(),
        "item_stack" => value["item"].is_string() && value["count"].is_u64(),
        "component" => value["text"].is_string(),
        "optional_component" => value.is_null() || value["text"].is_string(),
        "vector3" | "rotations" | "block_pos" => value.as_array().is_some_and(|a| a.len() == 3),
        "quaternion" => value.as_array().is_some_and(|a| a.len() == 4),
        _ => !value.is_object() || value.get("unknown").is_none(),
    }
}

/// `entity_data.json`: the synched data serializers by id, the classes that declare accessors
/// (parents first; each with its accessors `[index, field, serializer id, default]`) and the
/// types whose defaults differ from their class's.
#[allow(clippy::too_many_lines, reason = "checks the three sections, in order")]
fn entity_data(
    raw: &Value,
    data: &Inputs,
    types: &[Value],
    class_names: &[String],
) -> Result<String> {
    let section = &raw["entity_data"];
    let serializers: Vec<&str> = section["serializers"]
        .as_array()
        .context("serializers")?
        .iter()
        .map(|s| s.as_str().context("serializer name"))
        .collect::<Result<_>>()?;
    ensure!(
        serializers.iter().collect::<BTreeSet<_>>().len() == serializers.len(),
        "duplicate serializer names"
    );

    // Chain length (number of indices) per class, to check contiguity.
    let mut lengths: HashMap<&str, usize> = HashMap::new();
    let mut classes = Vec::new();
    let mut serializer_of: HashMap<(String, u64), String> = HashMap::new();
    for class in section["classes"].as_array().context("classes")? {
        let name = string(class, "class", "entity data class")?;
        let start = match &class["parent"] {
            Value::Null => 0,
            Value::String(parent) => *lengths
                .get(parent.as_str())
                .with_context(|| format!("{name}: parent {parent} not listed before it"))?,
            other => bail!("{name}: parent {other}"),
        };
        let fields = class["fields"].as_array().context("fields")?;
        ensure!(!fields.is_empty(), "{name}: no fields");
        for (offset, field) in fields.iter().enumerate() {
            let index = field[0].as_u64().context("field index")?;
            ensure!(
                index == (start + offset) as u64,
                "{name}: field index {index}, expected {}",
                start + offset
            );
            ensure!(field[1].is_string(), "{name}: field name");
            let serializer = field[2].as_u64().context("serializer id")?;
            let serializer = serializers
                .get(usize::try_from(serializer)?)
                .with_context(|| format!("{name}: serializer {serializer}"))?;
            ensure!(
                default_fits(serializer, &field[3]),
                "{name}: default {} does not fit {serializer}",
                field[3]
            );
            serializer_of.insert((name.to_owned(), index), (*serializer).to_owned());
        }
        ensure!(
            lengths.insert(name, start + fields.len()).is_none(),
            "{name}: listed twice"
        );
        classes.push(class.clone());
    }
    ensure!(
        classes.len() == class_names.len(),
        "entity data classes changed"
    );

    // The data class chain of each type, for the overrides.
    let parents: HashMap<&str, Option<&str>> = section["classes"]
        .as_array()
        .context("classes")?
        .iter()
        .map(|c| {
            (
                c["class"].as_str().unwrap_or_default(),
                c["parent"].as_str(),
            )
        })
        .collect();
    let type_class: HashMap<&str, &str> = types
        .iter()
        .map(|t| {
            (
                t["name"].as_str().unwrap_or_default(),
                t["data_class"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    let raw_overrides = section["overrides"].as_object().context("overrides")?;
    let mut overrides = Vec::new();
    for t in types {
        let name = t["name"].as_str().unwrap_or_default();
        let Some(values) = raw_overrides.get(name) else {
            continue;
        };
        let class = type_class[name];
        for pair in values.as_array().context("override values")? {
            let index = pair[0].as_u64().context("override index")?;
            // The class in the chain that declares this index.
            let mut owner = Some(class);
            let mut serializer = None;
            while let Some(c) = owner {
                if let Some(s) = serializer_of.get(&(c.to_owned(), index)) {
                    serializer = Some(s);
                    break;
                }
                owner = parents.get(c).copied().flatten();
            }
            let serializer =
                serializer.with_context(|| format!("{name}: override of unknown index {index}"))?;
            ensure!(
                default_fits(serializer, &pair[1]),
                "{name}: override {} does not fit {serializer}",
                pair[1]
            );
        }
        overrides.push(json!({"type": name, "values": values}));
    }
    ensure!(
        overrides.len() == raw_overrides.len(),
        "overrides for unknown entity types"
    );
    data.check("minecraft:entity_type", "minecraft:player")?;

    let mut text = String::from("{\n\"serializers\": ");
    text.push_str(&serde_json::to_string(&serializers)?);
    push_lines(&mut text, "classes", &classes)?;
    push_lines(&mut text, "overrides", &overrides)?;
    text.push_str("\n}\n");
    Ok(text)
}

/// `mob_effects.json`: every mob effect in registry order.
fn mob_effects(raw: &Value, data: &Inputs) -> Result<Vec<Value>> {
    let list = raw["mob_effects"].as_array().context("mob_effects")?;
    let names: Vec<&str> = list
        .iter()
        .map(|e| string(e, "name", "mob effect"))
        .collect::<Result<_>>()?;
    data.check_order("minecraft:mob_effect", &names)?;
    let mut out = Vec::new();
    for (effect, name) in list.iter().zip(names) {
        let category = string(effect, "category", name)?;
        ensure!(
            ["beneficial", "harmful", "neutral"].contains(&category),
            "{name}: category {category}"
        );
        let color = effect["color"]
            .as_u64()
            .filter(|c| *c <= 0xFF_FFFF)
            .with_context(|| format!("{name}: color"))?;
        let particle = string(effect, "particle", name)?;
        data.check("minecraft:particle_type", particle)?;
        if let Some(sound) = effect["sound_on_added"].as_str() {
            data.check("minecraft:sound_event", sound)?;
        } else {
            ensure!(effect["sound_on_added"].is_null(), "{name}: sound_on_added");
        }
        let mut modifiers = Vec::new();
        for modifier in effect["modifiers"].as_array().context("modifiers")? {
            let attribute = string(modifier, "attribute", name)?;
            data.check("minecraft:attribute", attribute)?;
            let operation = string(modifier, "operation", name)?;
            ensure!(
                ["add_value", "add_multiplied_base", "add_multiplied_total"].contains(&operation),
                "{name}: operation {operation}"
            );
            modifiers.push(json!({
                "attribute": attribute,
                "id": string(modifier, "id", name)?,
                "amount": number(modifier, "amount", name)?,
                "operation": operation,
            }));
        }
        let ticks = |key: &str| -> Result<u64> {
            effect[key]
                .as_u64()
                .with_context(|| format!("{name}: {key}"))
        };
        out.push(json!({
            "name": name,
            "category": category,
            "color": color,
            "instantaneous": boolean(effect, "instantaneous", name)?,
            "blend_in": ticks("blend_in")?,
            "blend_out": ticks("blend_out")?,
            "blend_out_advance": ticks("blend_out_advance")?,
            "particle": particle,
            "sound_on_added": effect["sound_on_added"],
            "modifiers": modifiers,
        }));
    }
    Ok(out)
}

/// `potions.json`: every potion in registry order with its effects.
fn potions(raw: &Value, data: &Inputs) -> Result<Vec<Value>> {
    let list = raw["potions"].as_array().context("potions")?;
    let names: Vec<&str> = list
        .iter()
        .map(|p| string(p, "name", "potion"))
        .collect::<Result<_>>()?;
    data.check_order("minecraft:potion", &names)?;
    let mut out = Vec::new();
    for (potion, name) in list.iter().zip(names) {
        let mut effects = Vec::new();
        for effect in potion["effects"].as_array().context("potion effects")? {
            let id = string(effect, "effect", name)?;
            data.check("minecraft:mob_effect", id)?;
            let duration = effect["duration"].as_i64().context("duration")?;
            let amplifier = effect["amplifier"]
                .as_u64()
                .filter(|a| *a <= 255)
                .context("amplifier")?;
            effects.push(json!({
                "effect": id,
                "duration": duration,
                "amplifier": amplifier,
                "ambient": boolean(effect, "ambient", name)?,
                "visible": boolean(effect, "visible", name)?,
                "show_icon": boolean(effect, "show_icon", name)?,
            }));
        }
        out.push(json!({
            "name": name,
            "base_name": string(potion, "base_name", name)?,
            "effects": effects,
        }));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Output: one array element per line (reviewable diffs, small files)
// ---------------------------------------------------------------------------------------------

fn push_lines(text: &mut String, key: &str, values: &[Value]) -> Result<()> {
    text.push(',');
    push_lines_first(text, key, values)
}

fn push_lines_first(text: &mut String, key: &str, values: &[Value]) -> Result<()> {
    text.push('\n');
    text.push_str(&serde_json::to_string(key)?);
    text.push_str(": ");
    push_array(text, values)?;
    // `push_array` ends with a newline; the caller adds separators.
    text.pop();
    Ok(())
}

fn push_array(text: &mut String, values: &[Value]) -> Result<()> {
    text.push_str("[\n");
    for (index, value) in values.iter().enumerate() {
        text.push_str(&serde_json::to_string(value)?);
        if index + 1 < values.len() {
            text.push(',');
        }
        text.push('\n');
    }
    text.push_str("]\n");
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Climate cases
// ---------------------------------------------------------------------------------------------

/// The climate cases `ClimateCases.java` prints (format in its header): a shape check shared by
/// the extraction and the `climate_cases_parse` test. Plank's environment module reads the
/// values; this only makes sure every record is well formed and every section is present.
pub mod climate {
    use std::collections::BTreeSet;
    use std::fmt;

    use anyhow::{Context, Result, bail, ensure};

    /// The seeds of the simplex samples, in [`Summary::simplex`] order.
    pub const SIMPLEX_SEEDS: [&str; 3] = ["1234", "2345", "3456"];

    /// What a climate cases file holds.
    #[derive(Debug, Default, PartialEq, Eq)]
    pub struct Summary {
        /// The game version that printed it.
        pub version: String,
        /// The biomes of the temperature rows, in order.
        pub biomes: Vec<String>,
        /// Layers of the frozen-temperature stack.
        pub layers: usize,
        /// Simplex samples per seed, in [`SIMPLEX_SEEDS`] order.
        pub simplex: [usize; 3],
        /// Block columns of the temperature rows.
        pub columns: usize,
        /// Temperature rows.
        pub temps: usize,
        /// Frozen-modifier grids.
        pub frozen_grids: usize,
        /// Frozen-modifier cells over all grids.
        pub frozen_cells: usize,
        /// Zoom grids.
        pub zoom_grids: usize,
        /// Zoom cells over all grids.
        pub zoom_cells: usize,
    }

    impl fmt::Display for Summary {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(
                f,
                "{} biomes, {} stack layers, simplex samples {:?}, {} temperature rows of {} \
                 columns, {} frozen grids ({} cells), {} zoom grids ({} cells)",
                self.biomes.len(),
                self.layers,
                self.simplex,
                self.temps,
                self.columns,
                self.frozen_grids,
                self.frozen_cells,
                self.zoom_grids,
                self.zoom_cells
            )
        }
    }

    fn bits(text: &str) -> Result<u32> {
        ensure!(
            text.len() == 8 && text.bytes().all(|b| b.is_ascii_hexdigit()),
            "{text:?} is not 8 hex digits"
        );
        Ok(u32::from_str_radix(text, 16)?)
    }

    fn number<T: std::str::FromStr>(text: &str) -> Result<T>
    where
        T::Err: std::error::Error + Send + Sync + 'static,
    {
        text.parse::<T>()
            .with_context(|| format!("{text:?} is not a number"))
    }

    /// Checks one grid row: `cols` characters, each `x` or `.` (frozen) or a digit 0–7 (zoom).
    fn grid_row(row: &str, cols: usize, frozen: bool) -> bool {
        let valid = |b: u8| {
            if frozen {
                b == b'x' || b == b'.'
            } else {
                (b'0'..=b'7').contains(&b)
            }
        };
        row.len() == cols && row.bytes().all(valid)
    }

    /// Checks every record of a climate cases file and counts them.
    #[allow(
        clippy::too_many_lines,
        reason = "one arm per record kind, in the order the header lists them"
    )]
    pub fn parse(text: &str) -> Result<Summary> {
        let mut summary = Summary::default();
        let mut lines = text
            .lines()
            .enumerate()
            .filter(|(_, line)| !line.starts_with('#'));
        let mut seen_layers = BTreeSet::new();
        while let Some((index, line)) = lines.next() {
            let at = || format!("line {}: {line}", index + 1);
            let fields: Vec<&str> = line.split(' ').collect();
            let arity = |n: usize| -> Result<()> {
                ensure!(fields.len() == n, "{}: expected {n} fields", at());
                Ok(())
            };
            match fields[0] {
                "version" => {
                    arity(2)?;
                    fields[1].clone_into(&mut summary.version);
                }
                "biome" => {
                    arity(5)?;
                    bits(fields[2]).with_context(at)?;
                    ensure!(
                        ["none", "frozen"].contains(&fields[3])
                            && ["true", "false"].contains(&fields[4]),
                        "{}",
                        at()
                    );
                    summary.biomes.push(fields[1].to_owned());
                }
                "layer" => {
                    arity(5)?;
                    ensure!(fields[1] == "3456", "{}: layer of seed {}", at(), fields[1]);
                    ensure!(seen_layers.insert(fields[2].to_owned()), "{}", at());
                    number::<usize>(fields[2]).with_context(at)?;
                    number::<f64>(fields[3]).with_context(at)?;
                    bits(fields[4]).with_context(at)?;
                    summary.layers += 1;
                }
                "simplex" => {
                    let seed = SIMPLEX_SEEDS
                        .iter()
                        .position(|s| Some(*s) == fields.get(1).copied())
                        .with_context(|| format!("{}: unknown seed", at()))?;
                    arity(if seed == 2 { 5 + summary.layers } else { 5 })?;
                    for field in &fields[2..4] {
                        let v = number::<f64>(field).with_context(at)?;
                        ensure!(v.is_finite(), "{}", at());
                    }
                    for field in &fields[4..] {
                        bits(field).with_context(at)?;
                    }
                    summary.simplex[seed] += 1;
                }
                "columns" => {
                    ensure!(fields.len() > 1, "{}: no columns", at());
                    for column in &fields[1..] {
                        let (x, z) = column
                            .split_once(':')
                            .with_context(|| format!("{}: column {column}", at()))?;
                        number::<i32>(x).with_context(at)?;
                        number::<i32>(z).with_context(at)?;
                    }
                    summary.columns = fields.len() - 1;
                }
                "temp" => {
                    ensure!(summary.columns > 0, "{}: temp before columns", at());
                    arity(4 + summary.columns)?;
                    ensure!(
                        summary.biomes.iter().any(|b| b == fields[1]),
                        "{}: undeclared biome",
                        at()
                    );
                    number::<i32>(fields[2]).with_context(at)?;
                    number::<i32>(fields[3]).with_context(at)?;
                    for value in &fields[4..] {
                        let (t, p) = value
                            .split_once(':')
                            .with_context(|| format!("{}: value {value}", at()))?;
                        bits(t).with_context(at)?;
                        ensure!(["n", "r", "s"].contains(&p), "{}: precipitation {p}", at());
                    }
                    summary.temps += 1;
                }
                "frozen" | "zoom" => {
                    let frozen = fields[0] == "frozen";
                    arity(if frozen { 7 } else { 8 })?;
                    if frozen {
                        bits(fields[1]).with_context(at)?;
                    } else {
                        number::<i64>(fields[1]).with_context(at)?;
                        number::<i64>(fields[2]).with_context(at)?;
                    }
                    let start = if frozen { 2 } else { 3 };
                    for field in &fields[start..start + 3] {
                        number::<i32>(field).with_context(at)?;
                    }
                    let cols = number::<usize>(fields[start + 3]).with_context(at)?;
                    let rows = number::<usize>(fields[start + 4]).with_context(at)?;
                    ensure!(cols > 0 && rows > 0, "{}: empty grid", at());
                    for _ in 0..rows {
                        let Some((_, row)) = lines.next() else {
                            bail!("{}: the grid ends early", at());
                        };
                        ensure!(
                            grid_row(row, cols, frozen),
                            "{}: bad grid row {row:?}",
                            at()
                        );
                    }
                    if frozen {
                        summary.frozen_grids += 1;
                        summary.frozen_cells += cols * rows;
                    } else {
                        summary.zoom_grids += 1;
                        summary.zoom_cells += cols * rows;
                    }
                }
                other => bail!("line {}: unknown record {other:?}", index + 1),
            }
        }
        ensure!(!summary.version.is_empty(), "no version record");
        ensure!(!summary.biomes.is_empty(), "no biomes");
        ensure!(summary.layers > 0, "no stack layers");
        ensure!(
            summary.simplex.iter().all(|n| *n > 0),
            "simplex samples missing for a seed: {:?}",
            summary.simplex
        );
        ensure!(summary.temps > 0, "no temperature rows");
        ensure!(summary.frozen_grids > 0, "no frozen-modifier grids");
        ensure!(summary.zoom_grids > 0, "no zoom grids");
        Ok(summary)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn climate_cases_parse() {
        let path = workspace_root().join(CLIMATE_FIXTURE);
        let text = fs::read_to_string(&path).unwrap();
        let summary = climate::parse(&text).unwrap();
        // The committed climate fixture was captured from the 26.3 probe.
        assert_eq!(summary.version, "26.3");
        assert_eq!(
            summary.biomes,
            [
                "plains",
                "windswept_hills",
                "taiga",
                "snowy_plains",
                "frozen_ocean",
                "deep_frozen_ocean",
                "desert"
            ]
        );
        assert_eq!(summary.layers, 3);
        assert_eq!(summary.simplex, [80, 84, 80]);
        assert_eq!(summary.columns, 8);
        // Seven biomes, two sea levels, ten heights each.
        assert_eq!(summary.temps, 7 * 2 * 10);
        assert_eq!(summary.frozen_grids, 2);
        assert_eq!(summary.frozen_cells, 64 * 64 + 32 * 32);
        // Three seeds, two heights each.
        assert_eq!(summary.zoom_grids, 6);
        assert_eq!(summary.zoom_cells, 6 * 24 * 24);
    }

    #[test]
    fn climate_parse_rejects_malformed_records() {
        let good = "version 26.3\nbiome plains 3f4ccccd none true\nlayer 3456 0 1.0 3e124925\n\
                    simplex 1234 0.5 -1.0 3eba98fd\nsimplex 2345 0.5 -1.0 3eba98fd\n\
                    simplex 3456 0.5 -1.0 3eba98fd 3eba98fd\ncolumns 0:0\n\
                    temp plains 63 100 3f4ccccd:r\nfrozen 3f000000 0 0 2 2 1\nx.\n\
                    zoom 0 1 -8 70 -8 2 1\n07\n";
        climate::parse(good).unwrap();
        for (from, to) in [
            ("3f4ccccd:r", "3f4ccccd:q"),
            ("x.\n", "x#\n"),
            ("07\n", "08\n"),
            ("3eba98fd 3eba98fd", "3eba98fd"),
            ("temp plains", "temp lowlands"),
            ("2 1\n07\n", "2 2\n07\n"),
        ] {
            assert!(
                climate::parse(&good.replace(from, to)).is_err(),
                "{from} -> {to}"
            );
        }
    }

    #[test]
    fn face_mask_of_bottom_half_side() {
        let mut table = ShapeTable::new();
        // A bottom slab's north face: x 0..1, y 0..0.5, spanning z.
        let raw = json!([[0.0, 0.0, 0.0, 1.0, 0.5, 1.0]]);
        let index = table.face_mask(&raw, 2).unwrap();
        let mask = table.masks[index];
        // Rows (y) 0..8 set: the low 128 bits.
        assert_eq!(mask, [u64::MAX, u64::MAX, 0, 0]);
        assert_eq!(table.face_mask(&json!([]), 0).unwrap(), 0);
        let full = json!([[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]);
        assert_eq!(table.face_mask(&full, 5).unwrap(), 1);
    }

    #[test]
    fn off_grid_face_is_rejected() {
        let mut table = ShapeTable::new();
        let raw = json!([[0.0, 0.0, 0.0, 1.0, 0.03125, 1.0]]);
        assert!(table.face_mask(&raw, 2).is_err());
        assert!(table.shape(&raw, true).is_err());
        assert_eq!(table.shape(&raw, false).unwrap(), 2);
    }

    #[test]
    fn face_box_must_span_its_axis() {
        let mut table = ShapeTable::new();
        let raw = json!([[0.0, 0.0, 0.0, 1.0, 0.5, 1.0]]);
        // As a down face the box would have to span y 0..1.
        assert!(table.face_mask(&raw, 0).is_err());
    }

    /// The probe source must compile against both server jars: the block sound class exists
    /// under a different name in each version (26.3 `SoundType`, 26.4 `BlockSoundSet`), so both
    /// are reached by reflection and neither may be named as a type.
    #[test]
    fn probe_source_names_no_version_specific_block_sound_class() {
        let source = fs::read_to_string(workspace_root().join(PROBE_SOURCE)).unwrap();
        let code = strip_java_comments_and_literals(&source);
        for class in ["BlockSoundSet", "SoundType"] {
            assert!(
                !names_word(&code, class),
                "the probe names {class} as a type; reach it by reflection so it compiles \
                 against both versions"
            );
        }
    }

    /// Whether `name` occurs as a whole identifier (not inside `collectSoundTypes`).
    fn names_word(code: &str, name: &str) -> bool {
        code.match_indices(name).any(|(at, _)| {
            let before = code[..at].chars().next_back();
            let after = code[at + name.len()..].chars().next();
            let word = |c: Option<char>| !c.is_some_and(|c| c.is_alphanumeric() || c == '_');
            word(before) && word(after)
        })
    }

    /// Java source with comments and string/char literals blanked out.
    fn strip_java_comments_and_literals(source: &str) -> String {
        let mut out = String::with_capacity(source.len());
        let mut chars = source.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '/' if chars.peek() == Some(&'/') => {
                    for c in chars.by_ref() {
                        if c == '\n' {
                            out.push('\n');
                            break;
                        }
                    }
                }
                '/' if chars.peek() == Some(&'*') => {
                    chars.next();
                    let mut prev = '\0';
                    for c in chars.by_ref() {
                        if prev == '*' && c == '/' {
                            break;
                        }
                        prev = c;
                    }
                }
                '"' => {
                    while let Some(c) = chars.next() {
                        if c == '\\' {
                            chars.next();
                        } else if c == '"' {
                            break;
                        }
                    }
                }
                '\'' => {
                    while let Some(c) = chars.next() {
                        if c == '\\' {
                            chars.next();
                        } else if c == '\'' {
                            break;
                        }
                    }
                }
                _ => out.push(c),
            }
        }
        out
    }
}
