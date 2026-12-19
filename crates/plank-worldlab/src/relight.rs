//! `worldlab relight-disk`: Plank's light engine against the light Paper saved (M8, design
//! §3 W5-S, LT §6.5 item 2). The main light oracle: Paper generates and lights a square of
//! noise terrain, Plank relights the same blocks and both lights are compared.
//!
//! 1. Paper's world (from `paper-gen`) is read twice from the same region files: normalized
//!    with its saved light (the reference, exactly as `compare-disk` reads it), and as raw
//!    chunk NBT for every FULL chunk of the square.
//! 2. Each raw chunk loses its light and the light-trust flags: the root's `isLightOn` and
//!    `starlight.light_version`, every section's `BlockLight`, `SkyLight` and
//!    `starlight.{block,sky}light_state`. Plank's codec then reads it as an unlit chunk, like
//!    any chunk Paper would relight.
//! 3. The square is lit in-process with Plank's engine (`plank-world`'s Starlight port and
//!    [`VanillaLightTable`]), in one of two orders ([`RelightOrder`]): rings around the centre
//!    with the lighting step's rule (each chunk lit from scratch with the chunks lit before it
//!    as neighbours, `plank_app::game::light::light_in_order`), or one `/paper fixlight` batch
//!    (`relight_chunks`).
//! 4. Each relit chunk is encoded the way Plank writes it under `[light] write-trusted`
//!    (Starlight form, D36) and normalized by the same reader as Paper's chunk; that light
//!    replaces the light of Paper's normalized chunk, so nothing but light can differ.
//! 5. Only the interior is compared, radius R − 2 by default: the outer rings lack a lit
//!    neighbourhood in Paper's world (E7) and in the relit square. Differences are counted in
//!    the usual categories (`light.{sky,block}.{state,level}`, `light.unknown`), plus the saved
//!    Starlight states the client view cannot show (`Hidden` against `Null`, hidden levels),
//!    which are added to `light.{sky,block}.state` with a note.
//!
//! The square comes from `worldlab-paper.json` next to the world (written by `paper-gen`)
//! unless given. Chunks of the square that are not FULL in Paper's world cannot be relit;
//! inside the interior they count as `chunk.skipped`.
//!
//! **Owner: M8 W5-S.**

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, anyhow, ensure};
use plank_anvil::codec::{CodecContext, decode_chunk, encode_chunk};
use plank_data::dimension::{DimensionType, dimension_type};
use plank_nbt::{Compound, Tag};
use plank_ports::ChunkLoadResult;
use plank_types::ChunkPos;
use plank_world::light::{AreaChunk, LightChunks, LightEngine, VanillaLightTable};
use plank_world::{Chunk, LightNibble, LightOrigin};
use serde::{Deserialize, Serialize};

use crate::anvil::{self, RegionFile};
use crate::diff::{Category, CategoryDiff, DiffReport, Example, Scope, diff_worlds};
use crate::disk;
use crate::known::KnownDifferences;
use crate::model::{ChunkCoord, NormalizedWorld, SourceKind};
use crate::settings::{DiffOptions, WorldSpec};

/// Label of the relit side in reports.
pub const LABEL: &str = "plank-relit";
/// Title of the comparison.
pub const TITLE: &str = "Relight: Paper's saved light vs Plank's engine";
/// Rings of the square left out of the comparison by default.
pub const DEFAULT_MARGIN: u32 = 2;
/// Stack of the relight thread: the codec clones nested NBT recursively, so it runs on a
/// stack as large as the server's storage workers'.
const STACK: usize = 8 * 1024 * 1024;
/// Root keys that make Paper trust a chunk's light.
const TRUST_KEYS: [&str; 2] = ["isLightOn", "starlight.light_version"];
/// Section keys that hold light.
const LIGHT_KEYS: [&str; 4] = [
    "BlockLight",
    "SkyLight",
    "starlight.blocklight_state",
    "starlight.skylight_state",
];
/// The light kinds of a section: (state key, array key).
const KINDS: [(&str, &str); 2] = [
    ("starlight.skylight_state", "SkyLight"),
    ("starlight.blocklight_state", "BlockLight"),
];
/// Examples of saved-state differences quoted per category.
const SAVED_EXAMPLES: usize = 20;

/// The order in which the square is relit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum RelightOrder {
    /// Rings around the centre, each chunk lit like the lighting step lights a chunk that
    /// became ready: from scratch, with the chunks lit before it as its lit neighbours.
    Load,
    /// One `/paper fixlight` batch (`relightChunks`) over the square, rings around the centre.
    Fixlight,
}

/// `worldlab relight-disk`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelightOptions {
    /// Paper's world directory (holds `level.dat` and `dimensions/`).
    pub paper_world: PathBuf,
    /// Dimension to relight.
    pub dimension: String,
    /// The square Paper pregenerated (centre and radius R).
    pub square: WorldSpec,
    /// Radius of the compared interior (R − [`DEFAULT_MARGIN`] by default).
    pub interior: u32,
    /// Lighting order.
    pub order: RelightOrder,
    /// Differ options.
    pub diff: DiffOptions,
}

/// The square `paper-gen` recorded in `worldlab-paper.json` next to `world_dir`, if any.
pub fn paper_square(world_dir: &Path) -> Option<WorldSpec> {
    let meta = world_dir.parent()?.join(crate::paper::META_FILE);
    let text = std::fs::read_to_string(meta).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    serde_json::from_value(value.get("spec")?.clone()).ok()
}

/// The default interior of a square of `radius`.
pub fn default_interior(radius: u32) -> u32 {
    radius.saturating_sub(DEFAULT_MARGIN)
}

/// `worldlab relight-disk` (see the module documentation).
pub fn relight_disk(options: &RelightOptions, known: &KnownDifferences) -> Result<DiffReport> {
    let dimension = dimension_type(&options.dimension)
        .with_context(|| format!("unknown dimension `{}`", options.dimension))?;
    ensure!(
        options.interior <= options.square.radius,
        "the interior (radius {}) must lie inside the square (radius {})",
        options.interior,
        options.square.radius
    );
    let interior = WorldSpec {
        radius: options.interior,
        ..options.square.clone()
    };
    let mut paper = disk::read_world(
        &options.paper_world,
        &options.dimension,
        Some(&options.square),
        disk::PAPER_LABEL,
    )
    .context("reading Paper's world")?;
    let full: BTreeSet<ChunkCoord> = paper.chunks.keys().copied().collect();
    let raw = read_raw(&options.paper_world, &options.dimension, &full)?;
    let untrusted = paper.chunks.values().filter(|c| c.light.is_none()).count();

    println!(
        "[relight-disk] relighting {} chunks ({:?} order)",
        raw.len(),
        options.order
    );
    let started = Instant::now();
    let order = options.order;
    let center = options.square.center;
    let to_relight = raw.clone();
    let relit = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("relight".to_owned())
            .stack_size(STACK)
            .spawn_scoped(scope, move || relight(to_relight, dimension, order, center))
            .context("starting the relight thread")?
            .join()
            .map_err(|_| anyhow!("the relight thread panicked"))?
    })?;
    let seconds = started.elapsed().as_secs_f64();

    let mut plank = relit_world(&paper, &relit, dimension)?;
    paper.retain_square(&interior);
    plank.retain_square(&interior);
    let mut report = diff_worlds(&paper, &plank, Scope::Disk, TITLE, &options.diff, known);
    if options.diff.compare_light {
        let saved = saved_state_differences(&raw, &relit, &interior, dimension);
        add_saved_differences(&mut report, saved, options.diff.max_examples, known);
    }
    report.notes.push(format!(
        "relit {} FULL chunks of the square of radius {} around chunk {} in {seconds:.2} s \
         ({} order); compared the interior of radius {} ({} chunks)",
        relit.len(),
        options.square.radius,
        options.square.center,
        match options.order {
            RelightOrder::Load => "load",
            RelightOrder::Fixlight => "fixlight",
        },
        interior.radius,
        interior.chunk_count()
    ));
    if untrusted > 0 {
        report.notes.push(format!(
            "{untrusted} chunks of Paper's square have no trusted light (Paper would relight \
             them): their light is unknown on Paper's side"
        ));
    }
    Ok(report)
}

/// Raw NBT of the chunks of `wanted` in a world's region files.
fn read_raw(
    world_dir: &Path,
    dimension: &str,
    wanted: &BTreeSet<ChunkCoord>,
) -> Result<BTreeMap<ChunkCoord, Compound>> {
    let dir = anvil::region_dir(world_dir, dimension);
    let regions: BTreeSet<(i32, i32)> = wanted.iter().map(|pos| pos.region()).collect();
    let mut raw = BTreeMap::new();
    for (region, path) in anvil::region_files(&dir)? {
        if !regions.contains(&region) {
            continue;
        }
        let file = RegionFile::open(&path)?;
        for pos in file.chunks() {
            if !wanted.contains(&pos) {
                continue;
            }
            if let Some(nbt) = file.read_chunk(pos)? {
                raw.insert(pos, nbt);
            }
        }
    }
    Ok(raw)
}

/// Removes a chunk's light and light-trust flags (see the module documentation).
pub fn strip_light(root: &mut Compound) {
    for key in TRUST_KEYS {
        root.remove(key);
    }
    if let Some(Tag::List(sections)) = root.get_mut("sections") {
        for section in sections.iter_mut() {
            if let Tag::Compound(section) = section {
                for key in LIGHT_KEYS {
                    section.remove(key);
                }
            }
        }
    }
}

/// Chunks of a map as the engine's chunk source for a batch relight (every chunk may be
/// used).
struct MapSource<'a>(&'a mut HashMap<ChunkPos, Chunk>);

impl LightChunks for MapSource<'_> {
    fn take_chunk(&mut self, pos: ChunkPos) -> Option<AreaChunk> {
        let chunk = self.0.get_mut(&pos)?;
        Some(AreaChunk::new(
            chunk.sections().to_vec(),
            chunk.take_light(),
        ))
    }

    fn put_chunk(&mut self, pos: ChunkPos, chunk: AreaChunk) {
        if let Some(stored) = self.0.get_mut(&pos) {
            stored.put_light(chunk.light);
        }
    }
}

/// `positions` in rings around `center` (Chebyshev distance, then z, then x).
pub fn ring_order(
    positions: impl IntoIterator<Item = ChunkPos>,
    center: ChunkCoord,
) -> Vec<ChunkPos> {
    let mut order: Vec<ChunkPos> = positions.into_iter().collect();
    order.sort_by_key(|pos| {
        let ring = (pos.x - center.x).abs().max((pos.z - center.z).abs());
        (ring, pos.z, pos.x)
    });
    order
}

/// Strips, decodes, relights and re-encodes the chunks (with trusted light, as `[light]
/// write-trusted` writes them).
fn relight(
    raw: BTreeMap<ChunkCoord, Compound>,
    dimension: &'static DimensionType,
    order: RelightOrder,
    center: ChunkCoord,
) -> Result<BTreeMap<ChunkCoord, Compound>> {
    let ctx = CodecContext {
        dimension,
        source: Path::new("relight-disk"),
    };
    let mut chunks: HashMap<ChunkPos, Chunk> = HashMap::new();
    for (pos, mut root) in raw {
        strip_light(&mut root);
        let slot = ChunkPos::new(pos.x, pos.z);
        let chunk = match decode_chunk(root, slot, &ctx) {
            ChunkLoadResult::Loaded(chunk) => *chunk,
            other => return Err(anyhow!("chunk {pos}: Plank's codec gave {other:?}")),
        };
        let light = chunk.light();
        ensure!(
            light
                .sky()
                .iter()
                .chain(light.block())
                .all(LightNibble::is_null),
            "chunk {pos}: light survived stripping"
        );
        chunks.insert(slot, chunk);
    }
    let positions = ring_order(chunks.keys().copied(), center);
    let mut engine = LightEngine::new();
    match order {
        RelightOrder::Load => {
            plank_app::game::light::light_in_order(&mut engine, &mut chunks, dimension, &positions);
        }
        RelightOrder::Fixlight => {
            engine.relight_chunks(
                &mut MapSource(&mut chunks),
                dimension,
                &VanillaLightTable,
                &positions,
            );
        }
    }
    let mut out = BTreeMap::new();
    for (pos, mut chunk) in chunks {
        let light = chunk.take_light();
        chunk.put_light(light.with_origin(LightOrigin::Trusted));
        let root = encode_chunk(&chunk, 0, &ctx)
            .map_err(|e| anyhow!("chunk {pos:?}: encoding the relit chunk: {e}"))?;
        out.insert(ChunkCoord::new(pos.x, pos.z), root);
    }
    Ok(out)
}

/// Paper's normalized world with each chunk's light replaced by the relit light.
fn relit_world(
    paper: &NormalizedWorld,
    relit: &BTreeMap<ChunkCoord, Compound>,
    dimension: &DimensionType,
) -> Result<NormalizedWorld> {
    let mut world = paper.clone();
    world.source.kind = SourceKind::PlankInProcess;
    LABEL.clone_into(&mut world.source.label);
    world.source.details = BTreeMap::from([(
        "light".to_owned(),
        "Plank's engine (plank-world), relit in-process from Paper's blocks".to_owned(),
    )]);
    let mut missing = Vec::new();
    for (pos, chunk) in &mut world.chunks {
        match relit.get(pos) {
            Some(root) => {
                chunk.light = disk::normalize_chunk_nbt(root, dimension)
                    .with_context(|| format!("reading the relit chunk {pos}"))?
                    .light;
            }
            None => missing.push(*pos),
        }
    }
    for pos in missing {
        world.chunks.remove(&pos);
        world.skipped.push(crate::model::SkippedChunk {
            pos,
            reason: "FULL in Paper's world, but not relit".to_owned(),
            unfinished: false,
        });
    }
    Ok(world)
}

/// One light section as saved: Starlight state (absent = 0) and array.
type Saved = (i64, Option<Vec<i8>>);

/// Sky and block light of a chunk compound as saved, by light section index.
fn saved_light(root: &Compound, dimension: &DimensionType) -> [Vec<Saved>; 2] {
    let count = dimension.section_count() + 2;
    let base = i64::from(dimension.min_section_y()) - 1;
    let mut out = [vec![(0, None); count], vec![(0, None); count]];
    for tag in root.list("sections").unwrap_or_default() {
        let Some(section) = tag.as_compound() else {
            continue;
        };
        let Some(y) = section.get("Y").and_then(Tag::as_i64) else {
            continue;
        };
        let Some(index) = usize::try_from(y - base).ok().filter(|&i| i < count) else {
            continue;
        };
        for (kind, (state_key, array_key)) in KINDS.into_iter().enumerate() {
            let state = section.get(state_key).and_then(Tag::as_i64).unwrap_or(0);
            let array = section.byte_array(array_key).map(<[i8]>::to_vec);
            out[kind][index] = (state, array);
        }
    }
    out
}

/// What a client sees of a saved section (the disk reader's mapping): 0 no data, 1 all zero,
/// 2 the array.
fn client_view(saved: &Saved) -> (u8, Option<&[i8]>) {
    match saved.0 {
        1 => (1, None),
        2 => (2, saved.1.as_deref()),
        _ => (0, None),
    }
}

/// A saved-state difference the client view does not show.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SavedDifference {
    category: Category,
    chunk: ChunkCoord,
    /// Light section y.
    section: i32,
    paper: String,
    plank: String,
}

/// The saved light sections (interior chunks only) whose state or array differs while the
/// client view of both is the same.
fn saved_state_differences(
    paper: &BTreeMap<ChunkCoord, Compound>,
    relit: &BTreeMap<ChunkCoord, Compound>,
    interior: &WorldSpec,
    dimension: &DimensionType,
) -> Vec<SavedDifference> {
    let base = dimension.min_section_y() - 1;
    let mut out = Vec::new();
    for (pos, root) in paper.iter().filter(|(pos, _)| interior.contains(**pos)) {
        let Some(other) = relit.get(pos) else {
            continue;
        };
        let (left, right) = (saved_light(root, dimension), saved_light(other, dimension));
        let categories = [Category::SkyLightState, Category::BlockLightState];
        for (kind, category) in categories.into_iter().enumerate() {
            if kind == 0 && !dimension.has_skylight {
                continue;
            }
            for (index, (a, b)) in left[kind].iter().zip(&right[kind]).enumerate() {
                if a == b || client_view(a) != client_view(b) {
                    continue;
                }
                let describe = |saved: &Saved| match &saved.1 {
                    Some(_) => format!("saved state {} with levels", saved.0),
                    None => format!("saved state {}", saved.0),
                };
                out.push(SavedDifference {
                    category,
                    chunk: *pos,
                    section: base.saturating_add(i32::try_from(index).unwrap_or(i32::MAX)),
                    paper: describe(a),
                    plank: describe(b),
                });
            }
        }
    }
    out
}

/// Adds saved-state differences to the report's state categories (count, chunks affected,
/// examples, chunk map and verdict all follow).
fn add_saved_differences(
    report: &mut DiffReport,
    differences: Vec<SavedDifference>,
    max_examples: usize,
    known: &KnownDifferences,
) {
    if differences.is_empty() {
        return;
    }
    report.notes.push(format!(
        "{} light sections are saved with another Starlight state than Paper's although a \
         client sees the same light (Hidden vs Null, hidden levels); counted in \
         light.*.state",
        differences.len()
    ));
    for difference in differences {
        let category = difference.category;
        let position = category_slot(report, category, known);
        let entry = &mut report.categories[position];
        entry.count += 1;
        if entry.examples.len() < max_examples.min(SAVED_EXAMPLES) {
            entry.examples.push(Example {
                chunk: difference.chunk,
                block: None,
                section: Some(difference.section),
                left: difference.paper,
                right: difference.plank,
                note: Some("saved state only: the client view is equal".to_owned()),
            });
        }
        let map = &mut report.chunk_map;
        let slot = map
            .iter()
            .position(|(pos, _)| *pos == difference.chunk)
            .unwrap_or_else(|| {
                map.push((difference.chunk, Vec::new()));
                map.len() - 1
            });
        let touched = &mut map[slot].1;
        if !touched.contains(&category) {
            touched.push(category);
            touched.sort();
            entry.chunks_affected += 1;
        }
    }
}

/// The index of `category` in the report's categories, inserted in report order if absent.
fn category_slot(report: &mut DiffReport, category: Category, known: &KnownDifferences) -> usize {
    if let Some(position) = report
        .categories
        .iter()
        .position(|c| c.category == category)
    {
        return position;
    }
    let at = report
        .categories
        .iter()
        .position(|c| c.category > category)
        .unwrap_or(report.categories.len());
    report.categories.insert(
        at,
        CategoryDiff {
            category,
            count: 0,
            chunks_affected: 0,
            known: known.lookup(report.scope, category.token()).cloned(),
            examples: Vec::new(),
        },
    );
    at
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use plank_worldgen::FlatGenerator;

    use super::*;
    use crate::anvil::Compression;
    use crate::anvil::testing::RegionBuilder;
    use crate::diff::Verdict;
    use crate::settings::{LevelType, OVERWORLD};

    fn overworld() -> &'static DimensionType {
        dimension_type(OVERWORLD).unwrap()
    }

    fn state(name: &str) -> u16 {
        plank_data::blocks::default_state(name).unwrap()
    }

    fn spec(radius: u32) -> WorldSpec {
        WorldSpec {
            version: "26.3".to_owned(),
            level_type: LevelType::Flat,
            seed: 0,
            generator_settings: None,
            structures: false,
            center: ChunkCoord::new(0, 0),
            radius,
        }
    }

    /// A temporary world folder holding `chunks` (already encoded) in its region files.
    struct TestWorld(PathBuf);

    impl TestWorld {
        fn write(tag: &str, chunks: &BTreeMap<ChunkCoord, Compound>) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "worldlab-relight-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            std::fs::remove_dir_all(&dir).ok();
            let region_dir = dir.join("world").join("region");
            std::fs::create_dir_all(&region_dir).unwrap();
            let mut regions: BTreeMap<(i32, i32), RegionBuilder> = BTreeMap::new();
            for (pos, nbt) in chunks {
                regions
                    .entry(pos.region())
                    .or_insert_with(RegionBuilder::new)
                    .chunk(*pos, nbt, Compression::Zlib);
            }
            for ((x, z), builder) in regions {
                std::fs::write(region_dir.join(format!("r.{x}.{z}.mca")), builder.build()).unwrap();
            }
            Self(dir)
        }

        fn world(&self) -> PathBuf {
            self.0.join("world")
        }
    }

    impl Drop for TestWorld {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    /// A "Paper world" of radius 3: classic flat terrain with light sources, a roof and a
    /// pit near chunk borders, lit by Plank's engine and saved with trusted light.
    fn lit_square() -> BTreeMap<ChunkCoord, Compound> {
        let dimension = overworld();
        let generator = FlatGenerator::classic().unlit();
        let mut chunks: HashMap<ChunkPos, Chunk> = HashMap::new();
        for pos in spec(3).chunks() {
            let pos = ChunkPos::new(pos.x, pos.z);
            chunks.insert(
                pos,
                plank_ports::ChunkGenerator::generate(&generator, pos, dimension),
            );
        }
        let (glowstone, torch, stone) = (
            state("minecraft:glowstone"),
            state("minecraft:torch"),
            state("minecraft:stone"),
        );
        let mut set = |x: i32, y: i32, z: i32, block: u16| {
            let chunk = chunks.get_mut(&ChunkPos::new(x >> 4, z >> 4)).unwrap();
            let local = |v: i32| usize::try_from(v & 15).unwrap();
            chunk.set_block(local(x), y, local(z), block);
        };
        set(15, -60, 15, glowstone);
        set(-1, -60, 3, torch);
        for x in -3..=3 {
            for z in 4..=10 {
                set(x, -55, z, stone);
            }
        }
        for y in -63..=-61 {
            set(17, y, 0, 0);
        }
        let positions = ring_order(chunks.keys().copied(), ChunkCoord::new(0, 0));
        plank_app::game::light::light_in_order(
            &mut LightEngine::new(),
            &mut chunks,
            dimension,
            &positions,
        );
        let ctx = CodecContext {
            dimension,
            source: Path::new("test"),
        };
        chunks
            .into_iter()
            .map(|(pos, mut chunk)| {
                let light = chunk.take_light();
                chunk.put_light(light.with_origin(LightOrigin::Trusted));
                (
                    ChunkCoord::new(pos.x, pos.z),
                    encode_chunk(&chunk, 0, &ctx).unwrap(),
                )
            })
            .collect()
    }

    fn options(world: PathBuf, order: RelightOrder) -> RelightOptions {
        RelightOptions {
            paper_world: world,
            dimension: OVERWORLD.to_owned(),
            square: spec(3),
            interior: 1,
            order,
            diff: DiffOptions::default(),
        }
    }

    #[test]
    fn relight_strips_light_and_matches_its_own_engine() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let world = TestWorld::write("equal", &lit_square());
        for order in [RelightOrder::Load, RelightOrder::Fixlight] {
            let report =
                relight_disk(&options(world.world(), order), &KnownDifferences::default()).unwrap();
            assert_eq!(report.chunks_compared, 9, "{order:?}");
            assert_eq!(report.verdict(), Verdict::Equal, "{order:?}: {report:#?}");
            assert!(
                report
                    .notes
                    .iter()
                    .any(|n| n.contains("relit 49 FULL chunks"))
            );
        }
    }

    #[test]
    fn strip_light_removes_light_and_trust() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut root = lit_square().remove(&ChunkCoord::new(0, 0)).unwrap();
        assert!(root.contains_key("isLightOn"));
        strip_light(&mut root);
        assert!(!root.contains_key("isLightOn") && !root.contains_key("starlight.light_version"));
        for tag in root.list("sections").unwrap() {
            let section = tag.as_compound().unwrap();
            assert!(LIGHT_KEYS.iter().all(|key| !section.contains_key(key)));
        }
        assert!(section_ys(&root).len() > 2, "blocks and biomes stay");
    }

    fn section_ys(root: &Compound) -> Vec<i64> {
        root.list("sections")
            .unwrap()
            .iter()
            .filter_map(|t| t.as_compound()?.get("Y")?.as_i64())
            .collect()
    }

    /// The Starlight array of light section `y` of a chunk compound.
    fn array_mut<'a>(root: &'a mut Compound, y: i64, key: &str) -> &'a mut Vec<i8> {
        let Some(Tag::List(sections)) = root.get_mut("sections") else {
            panic!("no sections");
        };
        for tag in sections {
            let Tag::Compound(section) = tag else {
                continue;
            };
            if section.get("Y").and_then(Tag::as_i64) == Some(y) {
                let Some(Tag::ByteArray(bytes)) = section.get_mut(key) else {
                    panic!("section {y} has no {key}");
                };
                return bytes;
            }
        }
        panic!("no section {y}");
    }

    #[test]
    fn one_changed_nibble_is_one_difference_in_the_interior_only() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut chunks = lit_square();
        // Paper "saved" one block light level differently: the glowstone's own level at
        // (15, -60, 15), y 4 of section -4: index 4 << 8 | 15 << 4 | 15, the high nibble.
        let index = (4 << 8) | (15 << 4) | 15;
        let byte = &mut array_mut(
            chunks.get_mut(&ChunkCoord::new(0, 0)).unwrap(),
            -4,
            "BlockLight",
        )[index >> 1];
        assert_eq!((*byte >> 4) & 15, 15);
        *byte &= 0x0F;
        // A change outside the interior is not compared.
        let outside = array_mut(
            chunks.get_mut(&ChunkCoord::new(3, 3)).unwrap(),
            -4,
            "SkyLight",
        );
        outside[0] = 0x11;
        let world = TestWorld::write("one", &chunks);
        let report = relight_disk(
            &options(world.world(), RelightOrder::Load),
            &KnownDifferences::default(),
        )
        .unwrap();
        assert_eq!(report.verdict(), Verdict::Different);
        assert_eq!(report.categories.len(), 1, "{report:#?}");
        let category = &report.categories[0];
        assert_eq!(
            (category.category, category.count, category.chunks_affected),
            (Category::BlockLightLevel, 1, 1)
        );
        let example = &category.examples[0];
        assert_eq!(example.block, Some([15, -60, 15]));
        assert_eq!((example.left.as_str(), example.right.as_str()), ("0", "15"));
    }

    #[test]
    fn hidden_against_null_is_a_saved_state_difference() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut chunks = lit_square();
        // Paper "saved" a hidden block light section where Plank saves nothing.
        let root = chunks.get_mut(&ChunkCoord::new(1, 0)).unwrap();
        let Some(Tag::List(sections)) = root.get_mut("sections") else {
            panic!("no sections");
        };
        let top = sections
            .iter_mut()
            .filter_map(|tag| match tag {
                Tag::Compound(section) => Some(section),
                _ => None,
            })
            .max_by_key(|section| section.get("Y").and_then(Tag::as_i64))
            .unwrap();
        assert!(!top.contains_key("starlight.blocklight_state"));
        top.insert("starlight.blocklight_state", Tag::Int(3));
        top.insert("BlockLight", Tag::ByteArray(vec![0x11; 2048]));
        let world = TestWorld::write("hidden", &chunks);
        let report = relight_disk(
            &options(world.world(), RelightOrder::Load),
            &KnownDifferences::default(),
        )
        .unwrap();
        assert_eq!(report.verdict(), Verdict::Different);
        let category = report.category(Category::BlockLightState).unwrap();
        assert_eq!((category.count, category.chunks_affected), (1, 1));
        assert!(
            category.examples[0]
                .note
                .as_deref()
                .unwrap()
                .contains("saved state only")
        );
        assert_eq!(category.examples[0].left, "saved state 3 with levels");
        assert_eq!(category.examples[0].right, "saved state 0");
        let entry = report
            .chunk_map
            .iter()
            .find(|(pos, _)| *pos == ChunkCoord::new(1, 0))
            .unwrap();
        assert_eq!(entry.1, [Category::BlockLightState]);
    }

    #[test]
    fn square_from_the_paper_meta_file() {
        let dir =
            std::env::temp_dir().join(format!("worldlab-relight-meta-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("world")).unwrap();
        let mut spec = spec(12);
        spec.level_type = LevelType::Normal;
        let meta = serde_json::json!({ "spec": spec, "paper": {} });
        std::fs::write(dir.join(crate::paper::META_FILE), meta.to_string()).unwrap();
        assert_eq!(paper_square(&dir.join("world")), Some(spec));
        assert_eq!(paper_square(&dir.join("other").join("world")), None);
        assert_eq!(default_interior(12), 10);
        assert_eq!(default_interior(1), 0);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn ring_order_starts_at_the_centre() {
        let positions = spec(1)
            .chunks()
            .into_iter()
            .map(|p| ChunkPos::new(p.x + 5, p.z));
        let order = ring_order(positions, ChunkCoord::new(5, 0));
        assert_eq!(order[0], ChunkPos::new(5, 0));
        assert_eq!(order.len(), 9);
        assert_eq!(order[1], ChunkPos::new(4, -1));
    }
}
