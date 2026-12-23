//! Chunk NBT (26.3 `SerializableChunkData`, as Paper writes it) to [`NormalizedChunk`], and
//! the `compare-disk` command.
//!
//! Normalization rules (see the M3 research reports for the format):
//!
//! * only `Status = minecraft:full` chunks are compared; others go to
//!   [`crate::model::NormalizedWorld::skipped`];
//! * `sections[].block_states` / `biomes`: palette + `data` (bits from the palette size:
//!   blocks `max(4, ceil_log2(n))`, biomes `ceil_log2(n)`, no data when `n == 1`); palette
//!   entries are a bare string (the block's **default** state), `{id, properties}`, or the
//!   `{"": value}` wrapper of heterogeneous lists; every entry becomes the canonical name with
//!   all properties (defaults filled from `plank-data`); missing sections are air / plains;
//!   sections outside the build height only carry light;
//! * counts are derived from the names (`plank_data::blocks::is_air` / `has_fluid`);
//! * heightmaps: the three client types from `Heightmaps`, decoded with
//!   [`crate::model::decode_heightmap`];
//! * light (Starlight, as Paper sends it): trusted only if the status is at least `light`,
//!   `isLightOn` exists (any value) and `starlight.light_version == 10`; otherwise
//!   `light = None`. Per light section and kind, `starlight.{sky,block}light_state` (a present
//!   non-integer tag reads as 0, like Paper's `getIntOr`): absent or negative, 0 or 3 → `Null`;
//!   1 → `Empty`; 2 → `Data(SkyLight | BlockLight)`. Sky is all `Null` without skylight;
//! * block entities: `id`, `x`/`y`/`z` (made local), the rest of the compound minus
//!   `keepPacked` as canonical NBT text; `keepPacked: 1b` entries are skipped (not sent);
//! * saved scheduled ticks (M9, [`normalize_ticks`]): `block_ticks` and `fluid_ticks` as
//!   ordered lists of `(i, x, y, z, t, p)` ([`crate::model::SavedTickEntry`]), kept in
//!   [`crate::model::NormalizedWorld::ticks`] by [`read_world`]. Nothing is dropped or
//!   repaired: an entry vanilla would drop on load (an unknown id, a position in another
//!   chunk) is compared as stored, and an entry without one of its six fields fails the
//!   chunk.
//!
//! Where vanilla would quietly repair a chunk, the normalizer makes the problem visible
//! instead (the reader also checks Plank's future Anvil writer):
//!
//! * a palette entry naming an unknown block, property or value becomes `?<raw text>` (vanilla:
//!   air or the property default), and so does a legacy `{Name, Properties}` entry;
//! * a container whose `data` is missing, has the wrong length for its palette or holds an
//!   index outside the palette fails the chunk (vanilla fails it too);
//! * missing `xPos`/`zPos`, or a position that differs from the region slot, fails the chunk
//!   (vanilla defaults to 0 / relocates it);
//! * a client heightmap that is missing or has the wrong length is left out (vanilla
//!   recomputes it), so the differ reports every column of it;
//! * Paper drops all saved light of a chunk and relights it when Starlight's
//!   `SWMRNibbleArray` cannot be built: the chunk's light is then unknown (`None`) when a
//!   section has state 2 or 3 without a 2048-byte array, a state above 3 (which Paper cannot
//!   send), or a state on a section outside the light range;
//! * a `BlockLight` / `SkyLight` byte array that is not 2048 bytes fails the chunk under any
//!   state (vanilla's `DataLayer` constructor throws, so the chunk does not load);
//! * when a world is read ([`read_world`]), a FULL chunk whose `DataVersion` is missing or is
//!   not one this build serves (26.3 or 26.4) is skipped with the reason: vanilla would run
//!   the data fixers from version -1, and Paper refuses newer chunks.
//!
//! **Owner: WP-B.**

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use plank_data::blocks;
use plank_data::dimension::{DimensionType, dimension_type};
use plank_nbt::{Compound, Tag};
use plank_world::{BitStorage, ceil_log2};

use crate::anvil::{self, RegionFile, full_identifier};
use crate::diff::{Category, DiffReport, Scope, diff_worlds};
use crate::known::KnownDifferences;
use crate::model::{
    BiomeGrid, ChunkCoord, ChunkLight, ChunkTicks, HeightmapType, LIGHT_BYTES, LightState,
    NormalizedBlockEntity, NormalizedChunk, NormalizedSection, NormalizedWorld, Paletted,
    SECTION_BIOMES, SECTION_BLOCKS, SavedTickEntry, SkippedChunk, SourceInfo, SourceKind,
    decode_heightmap, unpack, words_from_longs,
};
use crate::plank_source;
use crate::settings::{CompareDiskOptions, WorldSpec};
use crate::stats::{StatsReport, Tolerance, compare_stats};

/// The status of a chunk that is compared.
pub const FULL: &str = "minecraft:full";
/// Biome of a section without `biomes` (vanilla's default).
pub const DEFAULT_BIOME: &str = "minecraft:plains";
/// Block of a section without `block_states`.
pub const AIR: &str = "minecraft:air";
/// `starlight.light_version` Paper writes and trusts.
pub const STARLIGHT_LIGHT_VERSION: i64 = 10;
/// Label of Paper's side in reports.
pub const PAPER_LABEL: &str = "paper";
/// Reasons of skipped chunks quoted in report notes.
const NOTE_REASONS: usize = 5;

/// Chunk statuses in generation order (`ChunkStatus`).
const STATUSES: [&str; 10] = [
    "minecraft:empty",
    "minecraft:structure_starts",
    "minecraft:structure_references",
    "minecraft:biomes",
    "minecraft:terrain",
    "minecraft:features",
    "minecraft:initialize_light",
    "minecraft:light",
    "minecraft:spawn",
    FULL,
];

/// Position of a status in [`STATUSES`] (`None` for an unknown status).
fn status_rank(status: &str) -> Option<usize> {
    STATUSES.iter().position(|s| *s == status)
}

/// Normalizes one chunk compound (any status; the caller filters).
pub fn normalize_chunk_nbt(nbt: &Compound, dimension: &DimensionType) -> Result<NormalizedChunk> {
    let pos = ChunkCoord::new(int_field(nbt, "xPos")?, int_field(nbt, "zPos")?);
    // 26.4 renamed the root `Status` tag to `status`.
    let status = full_identifier(
        nbt.get("Status")
            .or_else(|| nbt.get("status"))
            .and_then(Tag::as_str)
            .context("missing Status")?,
    );
    let min_section_y = dimension.min_section_y();
    let section_count = dimension.section_count();
    let by_y = sections_by_y(nbt)?;
    for (&y, section) in &by_y {
        for key in ["BlockLight", "SkyLight"] {
            if let Some(Tag::ByteArray(bytes)) = section.get(key) {
                ensure!(
                    bytes.len() == LIGHT_BYTES,
                    "section {y}: `{key}` has {} bytes, not {LIGHT_BYTES}",
                    bytes.len()
                );
            }
        }
    }
    let version = chunk_version(nbt)?;
    let mut sections = Vec::with_capacity(section_count);
    for y in (min_section_y..).take(section_count) {
        let section = match by_y.get(&y) {
            Some(compound) => {
                normalize_section(compound, y, version).with_context(|| format!("section {y}"))?
            }
            None => NormalizedSection {
                y,
                blocks: Paletted::single(AIR),
                biomes: Paletted::single(DEFAULT_BIOME),
                biome_grid: grid_of(version),
                noise_biomes: None,
                non_air: Some(0),
                fluids: Some(0),
            },
        };
        sections.push(section);
    }
    Ok(NormalizedChunk {
        pos,
        light: normalize_light(nbt, &status, &by_y, dimension),
        status,
        min_section_y,
        sections,
        heightmaps: normalize_heightmaps(nbt, dimension),
        block_entities: normalize_block_entities(nbt)?,
        pending_post_processing: pending_post_processing(nbt),
    })
}

/// How many positions the chunk's `PostProcessing` lists hold.
fn pending_post_processing(nbt: &Compound) -> u32 {
    let Some(Tag::List(sections)) = nbt.get("PostProcessing") else {
        return 0;
    };
    let count: usize = sections
        .iter()
        .map(|section| match section {
            Tag::List(positions) => positions.len(),
            _ => 0,
        })
        .sum();
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// A required integer field (any integer tag type).
fn int_field(compound: &Compound, key: &str) -> Result<i32> {
    let value = compound
        .get(key)
        .and_then(Tag::as_i64)
        .with_context(|| format!("missing integer `{key}`"))?;
    i32::try_from(value).with_context(|| format!("`{key}` = {value} out of range"))
}

/// An optional integer field.
fn int(compound: &Compound, key: &str) -> Option<i64> {
    compound.get(key).and_then(Tag::as_i64)
}

/// A list element, without the `{"": value}` wrapper of heterogeneous lists.
fn unwrap_element(tag: &Tag) -> &Tag {
    match tag {
        Tag::Compound(c) if c.len() == 1 => c.get("").unwrap_or(tag),
        _ => tag,
    }
}

/// `sections` by `Y` (last one wins, like vanilla).
fn sections_by_y(nbt: &Compound) -> Result<BTreeMap<i32, &Compound>> {
    let mut by_y = BTreeMap::new();
    let list = match nbt.get("sections") {
        None => return Ok(by_y),
        Some(Tag::List(list)) => list,
        Some(other) => bail!("`sections` is a {:?}, not a list", other.tag_type()),
    };
    for (i, tag) in list.iter().enumerate() {
        let section = unwrap_element(tag)
            .as_compound()
            .with_context(|| format!("sections[{i}] is not a compound"))?;
        let y = int(section, "Y").unwrap_or(0);
        let y = i32::try_from(y).with_context(|| format!("sections[{i}]: Y = {y}"))?;
        by_y.insert(y, section);
    }
    Ok(by_y)
}

fn normalize_section(
    section: &Compound,
    y: i32,
    version: plank_data::GameVersion,
) -> Result<NormalizedSection> {
    let (blocks, non_air, fluids) = match section.get("block_states") {
        None => (Paletted::single(AIR), 0, 0),
        Some(Tag::Compound(c)) => block_container(c).context("block_states")?,
        Some(other) => bail!("block_states is a {:?}", other.tag_type()),
    };
    let (biomes, biome_grid, noise_biomes) = section_biomes(section, version)?;
    Ok(NormalizedSection {
        y,
        blocks,
        biomes,
        biome_grid,
        noise_biomes,
        non_air: Some(non_air),
        fluids: Some(fluids),
    })
}

/// The game version of a chunk's NBT: its `DataVersion`, or 26.3 when absent (the canonical
/// version). A chunk of the other version then fails on its container lengths, never reads on
/// the wrong grid.
fn chunk_version(nbt: &Compound) -> Result<plank_data::GameVersion> {
    let Some(tag) = nbt.get("DataVersion") else {
        return Ok(plank_data::GameVersion::V26_3);
    };
    let version = tag.as_i64().context("DataVersion is not a number")?;
    plank_data::game_version::ALL
        .iter()
        .copied()
        .find(|known| i64::from(known.data_version()) == version)
        .with_context(|| format!("DataVersion {version} is not a known version"))
}

/// The palette list of a container.
fn palette_list(container: &Compound) -> Result<&[Tag]> {
    match container.get("palette") {
        Some(Tag::List(list)) if !list.is_empty() => Ok(list),
        Some(Tag::List(_)) => bail!("empty palette"),
        Some(other) => bail!("palette is a {:?}", other.tag_type()),
        None => bail!("missing palette"),
    }
}

/// Palette indices of a container with `n` palette entries and `size` values packed with
/// `bits` bits per value (vanilla requires the exact long count and in-range indices).
fn container_indices(container: &Compound, n: usize, bits: u32, size: usize) -> Result<Vec<u32>> {
    let Some(Tag::LongArray(longs)) = container.get("data") else {
        bail!("palette of {n} entries without a `data` long array");
    };
    let expected = BitStorage::word_count(bits, size);
    ensure!(
        longs.len() == expected,
        "`data` has {} longs, expected {expected} ({n} entries, {bits} bits)",
        longs.len()
    );
    let indices = unpack(&words_from_longs(longs), bits, size);
    if let Some(bad) = indices
        .iter()
        .find(|&&i| usize::try_from(i).unwrap_or(usize::MAX) >= n)
    {
        bail!("palette index {bad} out of range ({n} entries)");
    }
    Ok(indices)
}

/// Block states with their non-air and fluid counts.
fn block_container(container: &Compound) -> Result<(Paletted, u16, u16)> {
    let palette = palette_list(container)?;
    let resolved: Vec<(String, Option<u16>)> = palette.iter().map(resolve_palette_entry).collect();
    let n = resolved.len();
    let (blocks, slot_counts) = if n == 1 {
        let count = u32::try_from(SECTION_BLOCKS).unwrap_or_default();
        (Paletted::single(resolved[0].0.clone()), vec![count])
    } else {
        let bits = ceil_log2(u32::try_from(n)?).max(4);
        let indices = container_indices(container, n, bits, SECTION_BLOCKS)?;
        let mut counts = vec![0u32; n];
        for &i in &indices {
            counts[usize::try_from(i)?] += 1;
        }
        let names: Vec<&str> = resolved.iter().map(|(name, _)| name.as_str()).collect();
        let blocks = Paletted::from_palette_indices(&names, &indices)
            .context("palette index out of range")?;
        (blocks, counts)
    };
    let (mut non_air, mut fluids) = (0u32, 0u32);
    for ((_, state), count) in resolved.iter().zip(slot_counts) {
        // An unknown block is not air (vanilla would load it as air: it shows as `?...`).
        let air = state.is_some_and(blocks::is_air);
        if !air {
            non_air += count;
            if state.is_some_and(blocks::has_fluid) {
                fluids += count;
            }
        }
    }
    Ok((blocks, u16::try_from(non_air)?, u16::try_from(fluids)?))
}

fn biome_container(container: &Compound, entries: usize) -> Result<Paletted> {
    let palette = palette_list(container)?;
    let names: Vec<String> = palette
        .iter()
        .map(|entry| match unwrap_element(entry) {
            Tag::String(name) => full_identifier(name),
            other => format!("?{}", canonical_nbt(other)),
        })
        .collect();
    let n = names.len();
    if n == 1 {
        return Ok(Paletted::single(names[0].clone()));
    }
    let bits = ceil_log2(u32::try_from(n)?);
    let indices = container_indices(container, n, bits, entries)?;
    Paletted::from_palette_indices(&names, &indices).context("palette index out of range")
}

/// The biome containers of a section: the main one and, for 26.4, the noise cells when the
/// chunk still stores them.
///
/// 26.3 stores its 4x4x4 noise cells in `biomes`. 26.4 stores the per-block 16x16x16 array
/// there: its `Strategy` has 4 bits per axis (4096 entries, index `y << 8 | z << 4 | x`) and
/// `ceil_log2(palette size)` bits per stored entry, as `biome_container` reads it. Only while
/// a chunk is a proto chunk does 26.4 also store the noise cells in `noise_biomes`: a full
/// chunk (`LevelChunk`) writes none. The entry count comes from the section's version, never
/// from trying a size and falling back: a `data` array of the wrong length is an error for 64
/// and for 4096 entries alike.
fn section_biomes(
    section: &Compound,
    version: plank_data::GameVersion,
) -> Result<(Paletted, BiomeGrid, Option<Paletted>)> {
    let entries = grid_of(version).size();
    let biomes = match section.get("biomes") {
        None => Paletted::single(DEFAULT_BIOME),
        Some(Tag::Compound(container)) => biome_container(container, entries).context("biomes")?,
        Some(other) => bail!("biomes is a {:?}", other.tag_type()),
    };
    let noise = match section.get("noise_biomes") {
        None => None,
        Some(Tag::Compound(container)) => {
            Some(biome_container(container, SECTION_BIOMES).context("noise_biomes")?)
        }
        Some(other) => bail!("noise_biomes is a {:?}", other.tag_type()),
    };
    Ok((biomes, grid_of(version), noise))
}

/// The biome grid a stored section of `version` has: 4x4x4 cells in 26.3, one per block in
/// 26.4.
fn grid_of(version: plank_data::GameVersion) -> BiomeGrid {
    match version {
        plank_data::GameVersion::V26_3 => BiomeGrid::Cells,
        plank_data::GameVersion::V26_4 => BiomeGrid::Blocks,
    }
}

/// The canonical name and state id of a block-state palette entry.
fn resolve_palette_entry(entry: &Tag) -> (String, Option<u16>) {
    let entry = unwrap_element(entry);
    let unknown = || (format!("?{}", canonical_nbt(entry)), None);
    match entry {
        Tag::String(name) => {
            let name = full_identifier(name);
            match blocks::default_state(&name) {
                Some(state) => (state_name(state), Some(state)),
                None => (format!("?{name}"), None),
            }
        }
        Tag::Compound(c) => {
            let Some(id) = c.get("id").and_then(Tag::as_str) else {
                return unknown();
            };
            let Some(block) = blocks::block(&full_identifier(id)) else {
                return unknown();
            };
            let mut overrides = Vec::new();
            match c.get("properties") {
                None => {}
                Some(Tag::Compound(props)) => {
                    for (key, value) in props.iter() {
                        let Some(value) = value.as_str() else {
                            return unknown();
                        };
                        overrides.push((key, value));
                    }
                }
                Some(_) => return unknown(),
            }
            match block.state_with(&overrides) {
                Some(state) => (state_name(state), Some(state)),
                None => unknown(),
            }
        }
        _ => unknown(),
    }
}

fn state_name(state: u16) -> String {
    crate::model::canonical_state_name(state).unwrap_or_else(|| format!("?{state}"))
}

/// The canonical name of a block-state palette entry (string, `{id, properties}` or the
/// `{"": ...}` list wrapper). Unknown blocks keep their raw text, prefixed with `?`.
pub fn canonical_palette_entry(entry: &Tag) -> String {
    resolve_palette_entry(entry).0
}

fn normalize_heightmaps(
    nbt: &Compound,
    dimension: &DimensionType,
) -> BTreeMap<HeightmapType, Vec<i32>> {
    let mut heightmaps = BTreeMap::new();
    let Some(Tag::Compound(saved)) = nbt.get("Heightmaps") else {
        return heightmaps;
    };
    let height = usize::try_from(dimension.height).unwrap_or_default();
    let bits = ceil_log2(u32::try_from(height + 1).unwrap_or(u32::MAX));
    let expected = BitStorage::word_count(bits, crate::model::COLUMNS);
    for kind in HeightmapType::CLIENT {
        if let Some(Tag::LongArray(longs)) = saved.get(kind.disk_name())
            && longs.len() == expected
        {
            let values = decode_heightmap(&words_from_longs(longs), dimension.min_y, height);
            heightmaps.insert(kind, values);
        }
    }
    heightmaps
}

/// Light as Paper would send it after loading the chunk, or `None` if Paper would relight it.
fn normalize_light(
    nbt: &Compound,
    status: &str,
    by_y: &BTreeMap<i32, &Compound>,
    dimension: &DimensionType,
) -> Option<ChunkLight> {
    let lit = status_rank(status)? >= status_rank("minecraft:light")?;
    let trusted = lit
        && nbt.get("isLightOn").is_some()
        && int(nbt, "starlight.light_version") == Some(STARLIGHT_LIGHT_VERSION);
    if !trusted {
        return None;
    }
    let count = dimension.section_count() + 2;
    let base = dimension.min_section_y() - 1;
    let mut sky = vec![LightState::Null; count];
    let mut block = vec![LightState::Null; count];
    for (&y, section) in by_y {
        let kinds = [
            (&mut block, BLOCK_LIGHT_STATE, "BlockLight", true),
            (
                &mut sky,
                SKY_LIGHT_STATE,
                "SkyLight",
                dimension.has_skylight,
            ),
        ];
        for (states, state_key, array_key, used) in kinds {
            let Some(state) = starlight_state(section, state_key) else {
                continue;
            };
            if !used {
                continue;
            }
            // Paper indexes its nibble arrays with `y - minSection`: out of range, it gives
            // up on the chunk's saved light.
            let index = usize::try_from(i64::from(y) - i64::from(base))
                .ok()
                .filter(|&i| i < count)?;
            states[index] = light_state(section, state, array_key)?;
        }
    }
    Some(ChunkLight { sky, block })
}

/// Starlight's block light state key of a section.
const BLOCK_LIGHT_STATE: &str = "starlight.blocklight_state";
/// Starlight's sky light state key of a section.
const SKY_LIGHT_STATE: &str = "starlight.skylight_state";

/// A section's Starlight state: `None` when absent or negative (Paper skips the section), a
/// present non-integer tag reads as 0 (`getIntOr(key, 0)`).
fn starlight_state(section: &Compound, key: &str) -> Option<i64> {
    let tag = section.get(key)?;
    let state = tag.as_i64().unwrap_or(0);
    (state >= 0).then_some(state)
}

/// One light section from its Starlight state; `None` when Paper could not build its nibble
/// array (it then relights the chunk) or could not send it.
fn light_state(section: &Compound, state: i64, array_key: &str) -> Option<LightState> {
    let array = match section.get(array_key) {
        Some(Tag::ByteArray(bytes)) if bytes.len() == LIGHT_BYTES => Some(bytes),
        _ => None,
    };
    match state {
        // NULL: no data for the client.
        0 => Some(LightState::Null),
        // UNINIT: all zero.
        1 => Some(LightState::Empty),
        // INIT: the array (required).
        2 => {
            array.map(|bytes| LightState::Data(bytes.iter().map(|&b| b.cast_unsigned()).collect()))
        }
        // HIDDEN: not sent, but the array is required all the same.
        3 => array.map(|_| LightState::Null),
        // Accepted when loading but `toVanillaNibble` throws when sending.
        _ => None,
    }
}

pub(crate) fn normalize_block_entities(nbt: &Compound) -> Result<Vec<NormalizedBlockEntity>> {
    let mut out = Vec::new();
    let list = match nbt.get("block_entities") {
        None => return Ok(out),
        Some(Tag::List(list)) => list,
        Some(other) => bail!("`block_entities` is a {:?}", other.tag_type()),
    };
    for (i, tag) in list.iter().enumerate() {
        let entity = unwrap_element(tag)
            .as_compound()
            .with_context(|| format!("block_entities[{i}] is not a compound"))?;
        if int(entity, "keepPacked").is_some_and(|v| v != 0) {
            continue;
        }
        let local = |key: &str| -> Result<u8> {
            let value = int_field(entity, key).with_context(|| format!("block_entities[{i}]"))?;
            Ok(u8::try_from(value & 15)?)
        };
        let (x, z) = (local("x")?, local("z")?);
        let y = int_field(entity, "y").with_context(|| format!("block_entities[{i}]"))?;
        let kind = entity
            .get("id")
            .and_then(Tag::as_str)
            .map_or_else(|| "?".to_owned(), full_identifier);
        let mut rest = entity.clone();
        for key in ["id", "x", "y", "z", "keepPacked"] {
            rest.remove(key);
        }
        out.push(NormalizedBlockEntity {
            x,
            y,
            z,
            kind,
            nbt: Some(canonical_nbt(&Tag::Compound(rest))),
        });
    }
    out.sort();
    Ok(out)
}

/// The chunk root key of the saved block ticks.
pub const BLOCK_TICKS: &str = "block_ticks";
/// The chunk root key of the saved fluid ticks.
pub const FLUID_TICKS: &str = "fluid_ticks";

/// The saved tick lists of a chunk compound, in stored order (see the module docs). A missing
/// list is empty.
pub fn normalize_ticks(nbt: &Compound) -> Result<ChunkTicks> {
    Ok(ChunkTicks {
        block: tick_list(nbt, BLOCK_TICKS)?,
        fluid: tick_list(nbt, FLUID_TICKS)?,
    })
}

fn tick_list(nbt: &Compound, key: &str) -> Result<Vec<SavedTickEntry>> {
    let list = match nbt.get(key) {
        None => return Ok(Vec::new()),
        Some(Tag::List(list)) => list,
        Some(other) => bail!("`{key}` is a {:?}, not a list", other.tag_type()),
    };
    list.iter()
        .enumerate()
        .map(|(i, tag)| {
            let entry = unwrap_element(tag)
                .as_compound()
                .with_context(|| format!("{key}[{i}] is not a compound"))?;
            let field = |name: &str| int_field(entry, name).with_context(|| format!("{key}[{i}]"));
            let id = match entry.get("i") {
                Some(Tag::String(id)) => full_identifier(id),
                Some(other) => format!("?{}", canonical_nbt(other)),
                None => bail!("{key}[{i}]: missing `i`"),
            };
            Ok(SavedTickEntry {
                id,
                pos: [field("x")?, field("y")?, field("z")?],
                delay: field("t")?,
                priority: field("p")?,
            })
        })
        .collect()
}

/// Canonical text of an NBT value: compound keys sorted, numbers with their type suffix
/// (SNBT-like). Used for block entity NBT here and in `net.rs`.
pub fn canonical_nbt(tag: &Tag) -> String {
    let mut out = String::new();
    write_nbt(tag, &mut out);
    out
}

fn write_nbt(tag: &Tag, out: &mut String) {
    // Writing to a `String` cannot fail.
    match tag {
        Tag::Byte(v) => _ = write!(out, "{v}b"),
        Tag::Short(v) => _ = write!(out, "{v}s"),
        Tag::Int(v) => _ = write!(out, "{v}"),
        Tag::Long(v) => _ = write!(out, "{v}L"),
        Tag::Float(v) => _ = write!(out, "{v:?}f"),
        Tag::Double(v) => _ = write!(out, "{v:?}d"),
        Tag::String(s) => write_string(s, out),
        Tag::ByteArray(values) => write_array(out, "B", values.iter().map(|v| format!("{v}b"))),
        Tag::IntArray(values) => write_array(out, "I", values.iter().map(ToString::to_string)),
        Tag::LongArray(values) => write_array(out, "L", values.iter().map(|v| format!("{v}L"))),
        Tag::List(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_nbt(item, out);
            }
            out.push(']');
        }
        Tag::Compound(compound) => {
            let mut entries: Vec<(&str, &Tag)> = compound.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            out.push('{');
            for (i, (key, value)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                let bare = !key.is_empty()
                    && key
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '+'));
                if bare {
                    out.push_str(key);
                } else {
                    write_string(key, out);
                }
                out.push(':');
                write_nbt(value, out);
            }
            out.push('}');
        }
    }
}

fn write_array(out: &mut String, kind: &str, values: impl Iterator<Item = String>) {
    out.push('[');
    out.push_str(kind);
    out.push(';');
    for (i, value) in values.enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&value);
    }
    out.push(']');
}

fn write_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => _ = write!(out, "\\u{:04x}", u32::from(c)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// What reading one stored chunk gave.
enum Outcome {
    /// A FULL chunk with its saved tick lists.
    Full(Box<NormalizedChunk>, ChunkTicks),
    /// Not comparable: why, and whether only because it is not fully generated.
    Skipped(String, bool),
}

impl Outcome {
    fn error(reason: String) -> Self {
        Self::Skipped(reason, false)
    }
}

/// Reads one region file: every chunk inside `filter` (if any), normalized or skipped.
fn read_region(
    path: &Path,
    dimension: &DimensionType,
    filter: Option<&WorldSpec>,
) -> Result<Vec<(ChunkCoord, Outcome)>> {
    let region = RegionFile::open(path)?;
    let mut out = Vec::new();
    for pos in region.chunks() {
        if filter.is_some_and(|f| !f.contains(pos)) {
            continue;
        }
        let outcome = match region.read_chunk(pos) {
            Err(e) => Outcome::error(format!("{e:#}")),
            Ok(None) => continue,
            Ok(Some(nbt)) => classify(pos, &nbt, dimension),
        };
        out.push((pos, outcome));
    }
    Ok(out)
}

fn classify(pos: ChunkCoord, nbt: &Compound, dimension: &DimensionType) -> Outcome {
    // 26.4 renamed the root `Status` tag to `status`; both releases are read here.
    let Some(status) = nbt
        .get("Status")
        .or_else(|| nbt.get("status"))
        .and_then(Tag::as_str)
        .map(full_identifier)
    else {
        return Outcome::error("missing Status".to_owned());
    };
    if status != FULL {
        return Outcome::Skipped(format!("status {status}"), true);
    }
    // Vanilla reads `DataVersion` as any number (`getIntOr`); a missing one means version -1.
    // Every release Plank serves has its own data version: a 26.3 or 26.4 world reads here.
    let expected = i64::from(plank_data::GameVersion::V26_3.data_version());
    match nbt.get("DataVersion").map(Tag::as_i64) {
        Some(Some(version))
            if plank_data::game_version::ALL
                .iter()
                .any(|known| i64::from(known.data_version()) == version) => {}
        Some(Some(version)) => {
            return Outcome::error(format!("DataVersion {version}, expected {expected}"));
        }
        Some(None) => return Outcome::error("DataVersion is not a number".to_owned()),
        None => return Outcome::error(format!("missing DataVersion (expected {expected})")),
    }
    match normalize_chunk_nbt(nbt, dimension) {
        Ok(chunk) if chunk.pos != pos => Outcome::error(format!(
            "stored in the slot of {pos} but its NBT says {}",
            chunk.pos
        )),
        Ok(chunk) => match normalize_ticks(nbt) {
            Ok(ticks) => Outcome::Full(Box::new(chunk), ticks),
            Err(e) => Outcome::error(format!("{e:#}")),
        },
        Err(e) => Outcome::error(format!("{e:#}")),
    }
}

/// Reads every FULL chunk of `dimension` in an Anvil world (optionally only inside `filter`).
pub fn read_world(
    world_dir: &Path,
    dimension: &str,
    filter: Option<&WorldSpec>,
    label: &str,
) -> Result<NormalizedWorld> {
    let dim =
        dimension_type(dimension).with_context(|| format!("unknown dimension `{dimension}`"))?;
    let dir = anvil::region_dir(world_dir, dimension);
    ensure!(
        dir.is_dir(),
        "no region directory for {dimension} in {} (expected {})",
        world_dir.display(),
        dir.display()
    );
    let regions = anvil::region_files(&dir)?;
    // One worker per group of region files: decoding dominates and regions are independent.
    let workers = std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .clamp(1, regions.len().max(1));
    let per_worker = regions.len().div_ceil(workers).max(1);
    let results: Vec<Result<Vec<(ChunkCoord, Outcome)>>> = std::thread::scope(|scope| {
        let handles: Vec<_> = regions
            .chunks(per_worker)
            .map(|group| {
                scope.spawn(move || -> Result<Vec<(ChunkCoord, Outcome)>> {
                    let mut out = Vec::new();
                    for (_, path) in group {
                        out.extend(read_region(path, dim, filter)?);
                    }
                    Ok(out)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("a region reader panicked")))
            })
            .collect()
    });
    let mut world = NormalizedWorld::new(
        SourceInfo {
            kind: SourceKind::PaperDisk,
            label: label.to_owned(),
            details: BTreeMap::new(),
        },
        dimension,
        dim.min_section_y(),
        dim.section_count(),
    );
    let mut ticks = BTreeMap::new();
    for result in results {
        for (pos, outcome) in result? {
            match outcome {
                Outcome::Full(chunk, chunk_ticks) => {
                    world.chunks.insert(pos, *chunk);
                    if !chunk_ticks.is_empty() {
                        ticks.insert(pos, chunk_ticks);
                    }
                }
                Outcome::Skipped(reason, unfinished) => world.skipped.push(SkippedChunk {
                    pos,
                    reason,
                    unfinished,
                }),
            }
        }
    }
    world.skipped.sort_by_key(|s| s.pos);
    world.ticks = Some(ticks);
    let (mut block_sections, mut cell_sections, mut uniform, mut noise_sections) =
        (0usize, 0usize, 0usize, 0usize);
    for chunk in world.chunks.values() {
        for section in &chunk.sections {
            if section.biomes.palette.len() == 1 {
                uniform += 1;
            } else if section.biome_grid == BiomeGrid::Blocks {
                block_sections += 1;
            } else {
                cell_sections += 1;
            }
            if section.noise_biomes.is_some() {
                noise_sections += 1;
            }
        }
    }
    println!(
        "[disk] {label} {dimension}: {block_sections} sections of per-block biomes, \
         {cell_sections} of 4x4x4 cells, {uniform} uniform, {noise_sections} with noise_biomes"
    );
    let details = &mut world.source.details;
    details.insert(
        "biome_containers".to_owned(),
        format!("{block_sections} block, {cell_sections} cell, {uniform} uniform, {noise_sections} noise"),
    );
    details.insert("path".to_owned(), world_dir.display().to_string());
    details.insert("region_dir".to_owned(), dir.display().to_string());
    details.insert("dimension".to_owned(), dimension.to_owned());
    details.insert("regions".to_owned(), regions.len().to_string());
    details.insert("full".to_owned(), world.chunks.len().to_string());
    details.insert("skipped".to_owned(), world.skipped.len().to_string());
    Ok(world)
}

/// A note about the skipped chunks of one side (count and the first reasons).
fn skipped_note(world: &NormalizedWorld) -> Option<String> {
    if world.skipped.is_empty() {
        return None;
    }
    let first: Vec<String> = world
        .skipped
        .iter()
        .take(NOTE_REASONS)
        .map(|s| format!("{}: {}", s.pos, s.reason))
        .collect();
    Some(format!(
        "{}: {} chunks inside the compared area are not comparable (first: {})",
        world.source.label,
        world.skipped.len(),
        first.join("; ")
    ))
}

/// The categories that stay exact when a noise world is compared statistically: which chunks
/// exist and their biomes (decoration never changes a biome, so Paper is deterministic there).
pub const EXACT_FOR_NOISE_WORLDS: [Category; 6] = [
    Category::OnlyLeft,
    Category::OnlyRight,
    Category::ChunkSkipped,
    Category::ChunkMissing,
    Category::Status,
    Category::Biome,
];

/// What a disk comparison found: the exact differ's report, and for a noise world the
/// statistical comparison that replaces its block-level categories.
#[derive(Debug, Clone, PartialEq)]
pub struct DiskComparison {
    /// The differ's report (restricted to [`EXACT_FOR_NOISE_WORLDS`] for a noise world).
    pub diff: DiffReport,
    /// The statistics of a noise world.
    pub stats: Option<StatsReport>,
}

/// Checks the lab's `--expect-block` / `--expect-biome` assertions on both sides.
fn check_expectations(
    paper: &NormalizedWorld,
    plank: &NormalizedWorld,
    diff: &crate::settings::DiffOptions,
) -> Result<()> {
    let mut missing = Vec::new();
    for name in &diff.expected_blocks {
        let mut counts = Vec::new();
        for world in [paper, plank] {
            let count: usize = world
                .chunks
                .values()
                .flat_map(|chunk| &chunk.sections)
                .map(|section| {
                    // An expectation names a block; a state with properties also matches.
                    (0..SECTION_BLOCKS)
                        .filter(|&i| section.blocks.get(i).split('[').next() == Some(name.as_str()))
                        .count()
                })
                .sum();
            counts.push(count);
        }
        eprintln!(
            "[disk] expected `{name}`: Paper {} and Plank {} blocks",
            counts[0], counts[1]
        );
        if counts.contains(&0) {
            missing.push(format!("{name} (Paper {}, Plank {})", counts[0], counts[1]));
        }
    }
    for name in &diff.expected_biomes {
        let mut counts = Vec::new();
        for world in [paper, plank] {
            let count: usize = world
                .chunks
                .values()
                .flat_map(|chunk| &chunk.sections)
                .map(|section| {
                    let size = if section.biomes.indices.len() > SECTION_BIOMES {
                        SECTION_BLOCKS
                    } else {
                        SECTION_BIOMES
                    };
                    (0..size).filter(|&i| section.biomes.get(i) == name).count()
                })
                .sum();
            counts.push(count);
        }
        eprintln!(
            "[disk] expected biome `{name}`: Paper {} and Plank {} cells",
            counts[0], counts[1]
        );
        if counts.contains(&0) {
            missing.push(format!("{name} (Paper {}, Plank {})", counts[0], counts[1]));
        }
    }
    ensure!(
        missing.is_empty(),
        "missing in the compared area: {}",
        missing.join(", ")
    );
    Ok(())
}

/// `worldlab compare-disk`: Paper's world against Plank's source. A noise world
/// (`level-type=normal`) gets the exact comparison of chunks and biomes only; use
/// [`compare_disk_with_stats`] to also get its statistics.
pub fn compare_disk(options: &CompareDiskOptions, known: &KnownDifferences) -> Result<DiffReport> {
    Ok(compare_disk_with_stats(options, known, false)?.diff)
}

/// Like [`compare_disk`], returning the statistical comparison of a noise world too.
/// `force_stats` treats the world as a noise world when its square is not known (a Plank
/// Anvil world without a dump manifest and no `--type`).
pub fn compare_disk_with_stats(
    options: &CompareDiskOptions,
    known: &KnownDifferences,
    force_stats: bool,
) -> Result<DiskComparison> {
    let mut paper = read_world(&options.paper_world, &options.dimension, None, PAPER_LABEL)
        .context("reading Paper's world")?;
    let (mut plank, plank_spec) =
        plank_source::load(&options.plank, &options.dimension).context("loading Plank's side")?;
    let filter = options.filter.clone().or(plank_spec);
    let mut dropped = 0;
    if let Some(filter) = &filter {
        paper.retain_square(filter);
        plank.retain_square(filter);
    } else {
        // No square known: the compared area is every chunk FULL on either side. Partly
        // generated chunks outside it (the ring of proto chunks around a pregenerated area)
        // are not part of it; unreadable chunks always are.
        let full: std::collections::BTreeSet<ChunkCoord> = paper
            .chunks
            .keys()
            .chain(plank.chunks.keys())
            .copied()
            .collect();
        for world in [&mut paper, &mut plank] {
            let before = world.skipped.len();
            world
                .skipped
                .retain(|s| !s.unfinished || full.contains(&s.pos));
            dropped += before - world.skipped.len();
        }
    }
    check_expectations(&paper, &plank, &options.diff)?;
    let mut report = diff_worlds(
        &paper,
        &plank,
        Scope::Disk,
        "Disk: Paper world vs Plank",
        &options.diff,
        known,
    );
    report.notes.push(match &filter {
        Some(f) => format!(
            "compared area: {} chunks of radius {} around chunk {}",
            f.chunk_count(),
            f.radius,
            f.center
        ),
        None => format!(
            "compared area: every chunk FULL on either side ({dropped} partly generated chunks \
             outside it ignored)"
        ),
    });
    report.notes.extend(skipped_note(&paper));
    report.notes.extend(skipped_note(&plank));
    let noise = force_stats || filter.as_ref().is_some_and(|f| f.level_type.is_noise());
    if !noise {
        return Ok(DiskComparison {
            diff: report,
            stats: None,
        });
    }
    let stats = compare_stats(
        &paper,
        &plank,
        Tolerance::default(),
        "Statistics: Paper vs Plank (noise world)",
    );
    let dropped = report.restrict_to(&EXACT_FOR_NOISE_WORLDS);
    let ignored: Vec<String> = dropped
        .iter()
        .map(|(category, count)| format!("{} {count}", category.token()))
        .collect();
    report.notes.push(format!(
        "noise world: chunks and biomes are compared exactly; blocks, heightmaps, counts, light \
         and block entities depend on Paper's decoration schedule and are compared statistically \
         (see Statistics). Exact differences not counted here: {}",
        if ignored.is_empty() {
            "none".to_owned()
        } else {
            ignored.join(", ")
        }
    ));
    Ok(DiskComparison {
        diff: report,
        stats: Some(stats),
    })
}

#[cfg(test)]
mod tests {
    use plank_ports::ChunkGenerator;
    use plank_types::ChunkPos;
    use plank_worldgen::FlatGenerator;

    use super::*;
    use crate::anvil::Compression;
    use crate::anvil::testing::RegionBuilder;
    use crate::settings::{DiffOptions, LevelType, OVERWORLD, PlankSource};

    #[test]
    fn pending_post_processing_counts_the_listed_positions() {
        let none = Compound::new();
        assert_eq!(pending_post_processing(&none), 0);
        let lists = Tag::List(vec![
            Tag::List(vec![Tag::Short(1), Tag::Short(2)]),
            Tag::List(Vec::new()),
            Tag::List(vec![Tag::Short(3)]),
        ]);
        let chunk = Compound::new().with("PostProcessing", lists);
        assert_eq!(pending_post_processing(&chunk), 3);
    }

    fn overworld() -> &'static DimensionType {
        dimension_type(OVERWORLD).unwrap()
    }

    fn strings(values: &[&str]) -> Tag {
        Tag::List(values.iter().map(|&v| Tag::from(v)).collect())
    }

    /// Packs palette indices like vanilla (no spanning, LSB first).
    fn pack(values: &[u32], bits: u32) -> Vec<i64> {
        let per_word = 64 / bits as usize;
        let mut words = vec![0u64; values.len().div_ceil(per_word)];
        for (i, &v) in values.iter().enumerate() {
            words[i / per_word] |= u64::from(v) << ((i % per_word) * bits as usize);
        }
        words.into_iter().map(u64::cast_signed).collect()
    }

    fn container(palette: Tag, data: Option<Vec<i64>>) -> Tag {
        let mut c = Compound::new().with("palette", palette);
        if let Some(data) = data {
            c.insert("data", data);
        }
        Tag::Compound(c)
    }

    /// Paper's overworld flat chunk (0, 0) as found in the M3 research (report 1 and 5): palette
    /// `[air, bedrock, dirt, grass_block]` (not first-occurrence order), light-only section -5,
    /// Starlight states, `isLightOn: 0b`, four heightmaps of 37 longs.
    fn paper_flat_chunk() -> Compound {
        let layer = |y: usize| match y {
            0 => 1,
            1 | 2 => 2,
            3 => 3,
            _ => 0,
        };
        let indices: Vec<u32> = (0..SECTION_BLOCKS).map(|i| layer(i >> 8)).collect();
        let mut sections = vec![Tag::Compound(
            Compound::new()
                .with("Y", -5i8)
                .with("starlight.blocklight_state", 1)
                .with("starlight.skylight_state", 1),
        )];
        for y in -4i8..20 {
            let mut section = Compound::new();
            if y == -4 {
                section.insert(
                    "block_states",
                    container(
                        strings(&[
                            "minecraft:air",
                            "minecraft:bedrock",
                            "minecraft:dirt",
                            "minecraft:grass_block",
                        ]),
                        Some(pack(&indices, 4)),
                    ),
                );
            } else {
                section.insert("block_states", container(strings(&["minecraft:air"]), None));
            }
            section.insert("biomes", container(strings(&["minecraft:plains"]), None));
            if y == -4 || y == -3 {
                let mut sky = vec![-1i8; LIGHT_BYTES];
                if y == -4 {
                    sky[..512].fill(0);
                }
                section.insert("SkyLight", Tag::ByteArray(sky));
                section.insert("starlight.skylight_state", 2);
                section.insert("starlight.blocklight_state", 1);
            }
            section.insert("Y", y);
            sections.push(Tag::Compound(section));
        }
        let mut longs = vec![0x0100_8040_2010_0804_i64; 36];
        longs.push(0x0000_0000_2010_0804);
        let heightmaps = [
            "MOTION_BLOCKING",
            "MOTION_BLOCKING_NO_LEAVES",
            "OCEAN_FLOOR",
            "WORLD_SURFACE",
        ]
        .into_iter()
        .fold(Compound::new(), |c, key| c.with(key, longs.clone()));
        Compound::new()
            .with("DataVersion", 5023)
            .with("xPos", 0)
            .with("yPos", -4)
            .with("zPos", 0)
            .with("Status", "minecraft:full")
            .with("sections", Tag::List(sections))
            .with("isLightOn", 0i8)
            .with("Heightmaps", heightmaps)
            .with("block_entities", Tag::List(Vec::new()))
            .with("starlight.light_version", 10)
    }

    fn section_of(nbt: &Compound, y: i32) -> NormalizedSection {
        normalize_chunk_nbt(nbt, overworld())
            .unwrap()
            .sections
            .into_iter()
            .find(|s| s.y == y)
            .unwrap()
    }

    fn with_section(section: Compound) -> Compound {
        Compound::new()
            .with("xPos", 0)
            .with("zPos", 0)
            .with("Status", "full")
            .with(
                "sections",
                Tag::List(vec![Tag::Compound(section.with("Y", 0i8))]),
            )
    }

    #[test]
    fn paper_flat_chunk_equals_plank_in_process() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let disk = normalize_chunk_nbt(&paper_flat_chunk(), overworld()).unwrap();
        let chunk = FlatGenerator::classic().generate(ChunkPos::new(0, 0), overworld());
        let plank = plank_source::normalize_plank_chunk(&chunk);
        assert_eq!(disk.sections, plank.sections);
        assert_eq!(disk.heightmaps, plank.heightmaps);
        assert_eq!(disk.light, plank.light);
        assert_eq!(disk, plank);
        assert_eq!(
            disk.sections[0].blocks.palette,
            [
                "minecraft:bedrock",
                "minecraft:dirt",
                "minecraft:grass_block[snowy=false]",
                "minecraft:air"
            ]
        );
        assert_eq!(disk.sections[0].non_air, Some(1024));
    }

    #[test]
    fn palette_entry_forms() {
        let entry = |tag: Tag| canonical_palette_entry(&tag);
        assert_eq!(
            entry(Tag::from("minecraft:grass_block")),
            "minecraft:grass_block[snowy=false]"
        );
        assert_eq!(entry(Tag::from("stone")), "minecraft:stone");
        let chest = Compound::new().with("id", "minecraft:chest").with(
            "properties",
            Compound::new()
                .with("type", "left")
                .with("waterlogged", "true"),
        );
        assert_eq!(
            entry(Tag::Compound(chest.clone())),
            "minecraft:chest[facing=north,type=left,waterlogged=true]"
        );
        // The heterogeneous-list wrapper.
        assert_eq!(
            entry(Tag::Compound(Compound::new().with("", "minecraft:air"))),
            "minecraft:air"
        );
        assert_eq!(
            entry(Tag::Compound(Compound::new().with("", chest))),
            "minecraft:chest[facing=north,type=left,waterlogged=true]"
        );
        // `id` without properties: the default state.
        assert_eq!(
            entry(Tag::Compound(
                Compound::new().with("id", "minecraft:oak_stairs")
            )),
            "minecraft:oak_stairs[facing=north,half=bottom,shape=straight,waterlogged=false]"
        );
        // Unknown names, properties and legacy keys stay visible.
        assert_eq!(entry(Tag::from("minecraft:nope")), "?minecraft:nope");
        let bad = Compound::new()
            .with("id", "minecraft:chest")
            .with("properties", Compound::new().with("color", "red"));
        assert!(entry(Tag::Compound(bad)).starts_with("?{id:\"minecraft:chest\""));
        let legacy = Compound::new().with("Name", "minecraft:stone");
        assert_eq!(entry(Tag::Compound(legacy)), "?{Name:\"minecraft:stone\"}");
        assert_eq!(entry(Tag::Int(3)), "?3");
    }

    #[test]
    fn palette_expansion_rules() {
        plank_mojang::testing::install_registries().expect("official server jar");
        // Two entries still use 4 bits (256 longs), in any palette order.
        let values: Vec<u32> = (0..4096).map(|i| u32::from(i % 3 == 0)).collect();
        let section = with_section(Compound::new().with(
            "block_states",
            container(
                strings(&["minecraft:stone", "minecraft:air"]),
                Some(pack(&values, 4)),
            ),
        ));
        let s = section_of(&section, 0);
        assert_eq!(s.blocks.get(0), "minecraft:air");
        assert_eq!(s.blocks.get(1), "minecraft:stone");
        assert_eq!(s.blocks.palette, ["minecraft:air", "minecraft:stone"]);
        assert_eq!(s.non_air, Some(4096 - 1366));
        // Wrong long count for 4 bits.
        let short = with_section(Compound::new().with(
            "block_states",
            container(
                strings(&["minecraft:stone", "minecraft:air"]),
                Some(pack(&values, 1)),
            ),
        ));
        assert!(normalize_chunk_nbt(&short, overworld()).is_err());
        // Missing data with two entries.
        let missing = with_section(Compound::new().with(
            "block_states",
            container(strings(&["minecraft:stone", "minecraft:air"]), None),
        ));
        assert!(normalize_chunk_nbt(&missing, overworld()).is_err());
        // Index outside the palette.
        let mut bad = values.clone();
        bad[7] = 2;
        let out_of_range = with_section(Compound::new().with(
            "block_states",
            container(
                strings(&["minecraft:stone", "minecraft:air"]),
                Some(pack(&bad, 4)),
            ),
        ));
        let error = normalize_chunk_nbt(&out_of_range, overworld()).unwrap_err();
        assert!(format!("{error:#}").contains("out of range"), "{error:#}");
        // Biomes: 2 entries use 1 bit (one long); a single entry needs no data.
        let biomes: Vec<u32> = (0..64).map(|i| u32::from(i % 4 == 3)).collect();
        let section = with_section(
            Compound::new()
                .with(
                    "biomes",
                    container(
                        strings(&["minecraft:nether_wastes", "minecraft:crimson_forest"]),
                        Some(pack(&biomes, 1)),
                    ),
                )
                .with(
                    "block_states",
                    container(strings(&["minecraft:water"]), Some(vec![1, 2, 3])),
                ),
        );
        let s = section_of(&section, 0);
        assert_eq!(s.biomes.get(3), "minecraft:crimson_forest");
        assert_eq!(s.biomes.get(0), "minecraft:nether_wastes");
        assert_eq!(s.blocks, Paletted::single("minecraft:water[level=0]"));
        assert_eq!((s.non_air, s.fluids), (Some(4096), Some(4096)));
        // Sections that are missing or outside the world.
        let chunk = normalize_chunk_nbt(&section, overworld()).unwrap();
        assert_eq!(chunk.sections.len(), 24);
        assert_eq!(chunk.sections[0].y, -4);
        assert_eq!(chunk.sections[0].blocks, Paletted::single(AIR));
        assert_eq!(chunk.sections[0].biomes, Paletted::single(DEFAULT_BIOME));
        assert_eq!(chunk.sections[0].non_air, Some(0));
    }

    #[test]
    fn a_26_3_section_never_reads_block_biomes() {
        plank_mojang::testing::install_registries().expect("official server jar");
        // A 4096-value data array in a 26.3 chunk is an error, never a per-block read.
        let values: Vec<u32> = (0..4096).map(|i| u32::from(i % 2 == 1)).collect();
        let section = with_section(Compound::new().with(
            "biomes",
            container(
                strings(&["minecraft:plains", "minecraft:desert"]),
                Some(pack(&values, 1)),
            ),
        ));
        let error = normalize_chunk_nbt(&section, overworld()).unwrap_err();
        assert!(format!("{error:#}").contains("expected"), "{error:#}");
    }

    /// The same section with an explicit `DataVersion` (26.4 sections are 4096 entries).
    fn section_of_version(section: Compound, version: plank_data::GameVersion) -> Compound {
        with_section(section).with("DataVersion", version.data_version())
    }

    #[test]
    fn a_26_4_section_never_reads_cell_biomes() {
        plank_mojang::testing::install_registries().expect("official server jar");
        // A 64-value data array in a 26.4 chunk is an error, never a cell read.
        let values: Vec<u32> = (0..64).map(|i| u32::from(i % 2 == 1)).collect();
        let section = section_of_version(
            Compound::new().with(
                "biomes",
                container(
                    strings(&["minecraft:plains", "minecraft:desert"]),
                    Some(pack(&values, 1)),
                ),
            ),
            plank_data::GameVersion::V26_4,
        );
        let error = normalize_chunk_nbt(&section, overworld()).unwrap_err();
        assert!(format!("{error:#}").contains("expected"), "{error:#}");
    }

    #[test]
    fn a_26_4_section_reads_all_4096_block_biomes() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let values: Vec<u32> = (0..4096).map(|i| u32::from(i % 2 == 1)).collect();
        let section = section_of_version(
            Compound::new().with(
                "biomes",
                container(
                    strings(&["minecraft:plains", "minecraft:desert"]),
                    Some(pack(&values, 1)),
                ),
            ),
            plank_data::GameVersion::V26_4,
        );
        let s = section_of(&section, 0);
        assert_eq!(s.biome_grid, BiomeGrid::Blocks);
        assert_eq!(s.biomes.indices.len(), 4096);
        assert_eq!(s.biomes.get(0), "minecraft:plains");
        assert_eq!(s.biomes.get(4001), "minecraft:desert");
    }

    #[test]
    fn noise_biomes_are_kept_next_to_the_block_biomes() {
        plank_mojang::testing::install_registries().expect("official server jar");
        // A proto 26.4 section can still hold its 4x4x4 noise cells next to the block array.
        let blocks: Vec<u32> = (0..4096).map(|i| u32::from(i % 2 == 1)).collect();
        let noise: Vec<u32> = (0..64).map(|i| u32::from(i % 2 == 1)).collect();
        let section = section_of_version(
            Compound::new()
                .with(
                    "biomes",
                    container(
                        strings(&["minecraft:plains", "minecraft:desert"]),
                        Some(pack(&blocks, 1)),
                    ),
                )
                .with(
                    "noise_biomes",
                    container(
                        strings(&["minecraft:plains", "minecraft:desert"]),
                        Some(pack(&noise, 1)),
                    ),
                ),
            plank_data::GameVersion::V26_4,
        );
        let s = section_of(&section, 0);
        assert_eq!(s.biome_grid, BiomeGrid::Blocks);
        assert_eq!(s.biomes.indices.len(), 4096);
        let noise = s.noise_biomes.expect("noise_biomes");
        assert_eq!(noise.indices.len(), 64);
        assert_eq!(noise.get(3), "minecraft:desert");
    }

    #[test]
    fn heightmaps_from_nbt() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let chunk = normalize_chunk_nbt(&paper_flat_chunk(), overworld()).unwrap();
        assert_eq!(chunk.heightmaps.len(), 3);
        assert!(chunk.heightmaps.values().all(|h| h == &vec![-60; 256]));
        // A wrong length is left out (vanilla recomputes it).
        let mut nbt = paper_flat_chunk();
        nbt.insert(
            "Heightmaps",
            Compound::new()
                .with("WORLD_SURFACE", vec![0i64; 36])
                .with("MOTION_BLOCKING", vec![0i64; 37]),
        );
        let chunk = normalize_chunk_nbt(&nbt, overworld()).unwrap();
        assert_eq!(
            chunk.heightmaps.keys().copied().collect::<Vec<_>>(),
            [HeightmapType::MotionBlocking]
        );
        assert_eq!(
            chunk.heightmaps[&HeightmapType::MotionBlocking],
            vec![-64; 256]
        );
    }

    #[test]
    fn light_states() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let chunk = normalize_chunk_nbt(&paper_flat_chunk(), overworld()).unwrap();
        let light = chunk.light.unwrap();
        assert_eq!(light.sky.len(), 26);
        // Section -5 (below the world) is index 0.
        assert_eq!(light.sky[0], LightState::Empty);
        assert_eq!(light.block[0], LightState::Empty);
        assert!(matches!(&light.sky[1], LightState::Data(b) if b[511] == 0 && b[512] == 0xFF));
        assert_eq!(light.sky[2], LightState::Data(vec![0xFF; LIGHT_BYTES]));
        assert_eq!(light.block[2], LightState::Empty);
        assert_eq!(light.sky[3], LightState::Null);

        // Not trusted: no isLightOn, another light version, or a status before `light`.
        let changes: [fn(&mut Compound); 3] = [
            |n| {
                n.remove("isLightOn");
            },
            |n| {
                n.insert("starlight.light_version", 9);
            },
            |n| {
                n.insert("Status", "minecraft:initialize_light");
            },
        ];
        for change in changes {
            let mut nbt = paper_flat_chunk();
            change(&mut nbt);
            assert_eq!(normalize_chunk_nbt(&nbt, overworld()).unwrap().light, None);
        }
        // `isLightOn` counts by presence only; status `light` is enough.
        let mut nbt = paper_flat_chunk();
        nbt.insert("isLightOn", 1i8);
        nbt.insert("Status", "minecraft:light");
        assert!(
            normalize_chunk_nbt(&nbt, overworld())
                .unwrap()
                .light
                .is_some()
        );

        // State 3 (hidden) is null for the client; state 2 without an array is inconsistent.
        let light_section = |state: i32, array: bool| {
            let mut s = Compound::new()
                .with("Y", 0i8)
                .with("starlight.blocklight_state", state);
            if array {
                s.insert("BlockLight", Tag::ByteArray(vec![0x11; LIGHT_BYTES]));
            }
            let mut nbt = paper_flat_chunk();
            nbt.insert("sections", Tag::List(vec![Tag::Compound(s)]));
            normalize_chunk_nbt(&nbt, overworld()).unwrap().light
        };
        assert_eq!(light_section(3, true).unwrap().block[5], LightState::Null);
        assert_eq!(
            light_section(2, true).unwrap().block[5],
            LightState::Data(vec![0x11; LIGHT_BYTES])
        );
        assert_eq!(light_section(2, false), None);
        // Paper cannot build a HIDDEN nibble array without data either, and a state above 3
        // cannot be sent: the chunk is relit (light unknown).
        assert_eq!(light_section(3, false), None);
        assert_eq!(light_section(4, true), None);
        // Negative states are absent states; NULL and UNINIT need no array.
        assert_eq!(light_section(-1, false).unwrap().block[5], LightState::Null);
        assert_eq!(light_section(0, false).unwrap().block[5], LightState::Null);
        assert_eq!(light_section(1, false).unwrap().block[5], LightState::Empty);

        // No skylight: every sky section is null. (The overworld chunk's block light states
        // below Y -1 are outside the nether's light range: Paper would relight it.)
        let nether = dimension_type("minecraft:the_nether").unwrap();
        let overworld_chunk = normalize_chunk_nbt(&paper_flat_chunk(), nether).unwrap();
        assert_eq!(overworld_chunk.light, None);
        let mut nbt = paper_flat_chunk();
        let Some(Tag::List(sections)) = nbt.remove("sections") else {
            panic!("no sections");
        };
        let in_range: Vec<Tag> = sections
            .into_iter()
            .filter(|s| {
                s.as_compound()
                    .and_then(|c| int(c, "Y"))
                    .is_some_and(|y| (-1..=16).contains(&y))
            })
            .collect();
        nbt.insert("sections", Tag::List(in_range));
        let light = normalize_chunk_nbt(&nbt, nether).unwrap().light.unwrap();
        assert_eq!(light.sky.len(), nether.section_count() + 2);
        assert!(light.sky.iter().all(|s| *s == LightState::Null));
    }

    /// Saved light Paper would discard: a state on a section outside the light range relights
    /// the chunk, and a light array of the wrong length fails the whole chunk.
    #[test]
    fn malformed_saved_light_follows_paper() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let with_extra_section = |section: Compound| {
            let mut nbt = paper_flat_chunk();
            let Some(Tag::List(mut sections)) = nbt.remove("sections") else {
                panic!("no sections");
            };
            sections.push(Tag::Compound(section));
            nbt.insert("sections", Tag::List(sections));
            normalize_chunk_nbt(&nbt, overworld())
        };
        // Light sections are -5..=20 in the overworld.
        let outside = Compound::new()
            .with("Y", 21i8)
            .with("starlight.blocklight_state", 1);
        assert_eq!(with_extra_section(outside).unwrap().light, None);
        let below = Compound::new()
            .with("Y", -6i8)
            .with("starlight.skylight_state", 0);
        assert_eq!(with_extra_section(below).unwrap().light, None);
        // Without a state the section does not matter to Paper's light.
        let stateless = Compound::new().with("Y", 21i8);
        assert!(with_extra_section(stateless).unwrap().light.is_some());
        // A sky state does not matter without skylight.
        let nether = dimension_type("minecraft:the_nether").unwrap();
        let mut nbt = paper_flat_chunk();
        nbt.insert(
            "sections",
            Tag::List(vec![Tag::Compound(
                Compound::new()
                    .with("Y", 40i8)
                    .with("starlight.skylight_state", 2),
            )]),
        );
        assert!(normalize_chunk_nbt(&nbt, nether).unwrap().light.is_some());

        // A 2047-byte array fails the chunk under any state, even none.
        for state in [None, Some(1), Some(2), Some(3)] {
            for key in ["BlockLight", "SkyLight"] {
                let mut nbt = paper_flat_chunk();
                edit_section(&mut nbt, 2, |section| {
                    section.insert(key, Tag::ByteArray(vec![0; LIGHT_BYTES - 1]));
                    if let Some(state) = state {
                        section.insert("starlight.blocklight_state", state);
                    }
                });
                let error = normalize_chunk_nbt(&nbt, overworld()).unwrap_err();
                assert!(format!("{error:#}").contains("2047 bytes"), "{error:#}");
            }
        }
    }

    /// Reading a world checks `DataVersion` on every FULL chunk.
    #[test]
    fn data_version_is_checked_when_reading() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let pos = ChunkCoord::new(0, 0);
        let reason = |nbt: &Compound| match classify(pos, nbt, overworld()) {
            Outcome::Full(..) => None,
            Outcome::Skipped(reason, unfinished) => {
                assert!(!unfinished);
                Some(reason)
            }
        };
        assert_eq!(reason(&paper_flat_chunk()), None);
        let mut nbt = paper_flat_chunk();
        nbt.remove("DataVersion");
        assert!(reason(&nbt).unwrap().contains("missing DataVersion"));
        nbt.insert("DataVersion", 9999);
        assert_eq!(reason(&nbt).unwrap(), "DataVersion 9999, expected 5023");
        nbt.insert("DataVersion", "5023");
        assert!(reason(&nbt).unwrap().contains("not a number"));
        // Any integer type is read like vanilla's `getIntOr`.
        nbt.insert("DataVersion", 5023i64);
        assert_eq!(reason(&nbt), None);
        // Chunks that are not FULL are unfinished, whatever their version.
        let mut ring = paper_flat_chunk();
        ring.insert("Status", "minecraft:biomes");
        ring.remove("DataVersion");
        assert!(matches!(
            classify(pos, &ring, overworld()),
            Outcome::Skipped(_, true)
        ));
    }

    #[test]
    fn block_entities_are_normalized() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut nbt = paper_flat_chunk();
        nbt.insert("xPos", -1);
        nbt.insert(
            "block_entities",
            Tag::List(vec![
                Tag::Compound(
                    Compound::new()
                        .with("id", "minecraft:sign")
                        .with("x", -3)
                        .with("y", -60)
                        .with("z", 17)
                        .with("keepPacked", 0i8)
                        .with("is_waxed", 0i8)
                        .with("front_text", Compound::new().with("color", "black")),
                ),
                Tag::Compound(
                    Compound::new()
                        .with("id", "chest")
                        .with("x", -16)
                        .with("y", -61)
                        .with("z", 0)
                        .with("keepPacked", 1i8),
                ),
                Tag::Compound(
                    Compound::new()
                        .with("id", "minecraft:barrel")
                        .with("x", -16)
                        .with("y", -62)
                        .with("z", 0),
                ),
            ]),
        );
        let chunk = normalize_chunk_nbt(&nbt, overworld()).unwrap();
        assert_eq!(chunk.pos, ChunkCoord::new(-1, 0));
        assert_eq!(
            chunk.block_entities,
            [
                NormalizedBlockEntity {
                    x: 0,
                    y: -62,
                    z: 0,
                    kind: "minecraft:barrel".to_owned(),
                    nbt: Some("{}".to_owned()),
                },
                NormalizedBlockEntity {
                    x: 13,
                    y: -60,
                    z: 1,
                    kind: "minecraft:sign".to_owned(),
                    nbt: Some("{front_text:{color:\"black\"},is_waxed:0b}".to_owned()),
                },
            ]
        );
    }

    #[test]
    fn canonical_nbt_text() {
        let tag = Tag::Compound(
            Compound::new()
                .with("z", 1i8)
                .with("a", 2i16)
                .with("m", Tag::List(vec![Tag::Int(3), Tag::Int(4)]))
                .with("l", 5i64)
                .with("f", 5.0f32)
                .with("d", 6.5f64)
                .with("b", Tag::ByteArray(vec![1, -1]))
                .with("i", vec![7, 8])
                .with("L", vec![9i64])
                .with("weird key", "say \"hi\"\n"),
        );
        assert_eq!(
            canonical_nbt(&tag),
            "{L:[L;9L],a:2s,b:[B;1b,-1b],d:6.5d,f:5.0f,i:[I;7,8],l:5L,m:[3,4],\
             \"weird key\":\"say \\\"hi\\\"\\n\",z:1b}"
        );
        assert_eq!(canonical_nbt(&Tag::List(Vec::new())), "[]");
    }

    #[test]
    fn chunk_level_errors() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut nbt = paper_flat_chunk();
        nbt.remove("xPos");
        assert!(normalize_chunk_nbt(&nbt, overworld()).is_err());
        let mut nbt = paper_flat_chunk();
        nbt.remove("Status");
        assert!(normalize_chunk_nbt(&nbt, overworld()).is_err());
        let mut nbt = paper_flat_chunk();
        nbt.insert("sections", 3);
        assert!(normalize_chunk_nbt(&nbt, overworld()).is_err());
    }

    /// Applies `edit` to section `y` of a chunk NBT.
    fn edit_section(nbt: &mut Compound, y: i8, edit: impl FnOnce(&mut Compound)) {
        let Some(Tag::List(mut sections)) = nbt.remove("sections") else {
            panic!("no sections");
        };
        let section = sections
            .iter_mut()
            .find_map(|tag| match tag {
                Tag::Compound(c) if c.get("Y") == Some(&Tag::Byte(y)) => Some(c),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no section {y}"));
        edit(section);
        nbt.insert("sections", Tag::List(sections));
    }

    /// Paper's flat chunk (0, 0) as NBT, normalized and diffed against Plank's unchanged
    /// in-process chunk.
    fn report_against_plank(nbt: &Compound) -> DiffReport {
        let world_of = |kind: SourceKind, chunk: NormalizedChunk| {
            let source = SourceInfo {
                kind,
                label: kind.name().to_owned(),
                details: BTreeMap::new(),
            };
            let mut world = NormalizedWorld::new(source, OVERWORLD, -4, 24);
            world.chunks.insert(chunk.pos, chunk);
            world
        };
        let generated = FlatGenerator::classic().generate(ChunkPos::new(0, 0), overworld());
        let plank = plank_source::normalize_plank_chunk(&generated);
        let paper = normalize_chunk_nbt(nbt, overworld()).unwrap();
        diff_worlds(
            &world_of(SourceKind::PaperDisk, paper),
            &world_of(SourceKind::PlankInProcess, plank),
            Scope::Disk,
            "test",
            &DiffOptions::default(),
            &KnownDifferences::default(),
        )
    }

    /// Asserts the report has exactly one category, with `count` differences, the first at
    /// `block` with Paper's and Plank's values.
    fn expect_only(
        nbt: &Compound,
        category: crate::diff::Category,
        count: u64,
        block: [i32; 3],
        (paper, plank): (&str, &str),
    ) {
        let report = report_against_plank(nbt);
        assert_eq!(report.categories.len(), 1, "{:#?}", report.categories);
        let diff = report.category(category).unwrap();
        assert_eq!(diff.count, count, "{category:?}");
        let first = &diff.examples[0];
        assert_eq!(first.block, Some(block), "{category:?}");
        assert_eq!((first.left.as_str(), first.right.as_str()), (paper, plank));
        assert_eq!(report.verdict(), crate::diff::Verdict::Different);
    }

    /// The palette indices of Paper's flat section -4 (`[air, bedrock, dirt, grass_block]`).
    fn flat_indices() -> Vec<u32> {
        (0..SECTION_BLOCKS)
            .map(|i| match i >> 8 {
                0 => 1,
                1 | 2 => 2,
                3 => 3,
                _ => 0,
            })
            .collect()
    }

    // Guards against false negatives on the disk path: a single changed value in Paper's
    // chunk NBT must survive normalization and be reported by the differ exactly once, in its
    // own category and at its own position, against Plank's (unchanged) chunk.

    #[test]
    fn unchanged_nbt_is_equal_to_plank() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let report = report_against_plank(&paper_flat_chunk());
        assert_eq!(report.verdict(), crate::diff::Verdict::Equal);
    }

    #[test]
    fn single_block_changes_in_nbt_are_reported() {
        use crate::diff::Category;
        plank_mojang::testing::install_registries().expect("official server jar");
        // One packed index: dirt at x 3, y -63, z 2 becomes bedrock (a value already in both
        // palettes).
        let mut nbt = paper_flat_chunk();
        edit_section(&mut nbt, -4, |section| {
            let mut indices = flat_indices();
            indices[(1 << 8) | (2 << 4) | 3] = 1;
            let palette = strings(&[
                "minecraft:air",
                "minecraft:bedrock",
                "minecraft:dirt",
                "minecraft:grass_block",
            ]);
            section.insert("block_states", container(palette, Some(pack(&indices, 4))));
        });
        let values = ("minecraft:bedrock", "minecraft:dirt");
        expect_only(&nbt, Category::BlockState, 1, [3, -63, 2], values);

        // One palette entry with a non-default property: the 256 grass blocks.
        let mut nbt = paper_flat_chunk();
        edit_section(&mut nbt, -4, |section| {
            let snowy = Compound::new()
                .with("id", "minecraft:grass_block")
                .with("properties", Compound::new().with("snowy", "true"));
            let palette = Tag::List(vec![
                Tag::from("minecraft:air"),
                Tag::from("minecraft:bedrock"),
                Tag::from("minecraft:dirt"),
                Tag::Compound(snowy),
            ]);
            section.insert(
                "block_states",
                container(palette, Some(pack(&flat_indices(), 4))),
            );
        });
        let values = (
            "minecraft:grass_block[snowy=true]",
            "minecraft:grass_block[snowy=false]",
        );
        expect_only(&nbt, Category::BlockState, 256, [0, -61, 0], values);
    }

    #[test]
    fn single_biome_and_heightmap_changes_in_nbt_are_reported() {
        use crate::diff::Category;
        plank_mojang::testing::install_registries().expect("official server jar");
        // One biome cell (x 4, y 0, z 4 of section 0).
        let mut nbt = paper_flat_chunk();
        edit_section(&mut nbt, 0, |section| {
            let mut cells = vec![0u32; SECTION_BIOMES];
            cells[(1 << 2) | 1] = 1;
            let palette = strings(&["minecraft:plains", "minecraft:desert"]);
            section.insert("biomes", container(palette, Some(pack(&cells, 1))));
        });
        let values = ("minecraft:desert", "minecraft:plains");
        expect_only(&nbt, Category::Biome, 1, [4, 0, 4], values);

        // One heightmap column (column 0 of MOTION_BLOCKING one block higher).
        let mut nbt = paper_flat_chunk();
        let Some(Tag::Compound(mut heightmaps)) = nbt.remove("Heightmaps") else {
            panic!("no heightmaps");
        };
        let Some(Tag::LongArray(mut longs)) = heightmaps.remove("MOTION_BLOCKING") else {
            panic!("no MOTION_BLOCKING");
        };
        longs[0] += 1;
        heightmaps.insert("MOTION_BLOCKING", longs);
        nbt.insert("Heightmaps", heightmaps);
        let category = Category::Heightmap(HeightmapType::MotionBlocking);
        expect_only(&nbt, category, 1, [0, -60, 0], ("-59", "-60"));
    }

    #[test]
    fn single_light_changes_in_nbt_are_reported() {
        use crate::diff::Category;
        plank_mojang::testing::install_registries().expect("official server jar");
        // One sky light nibble (x 1, y -48, z 0: the high nibble of byte 0 of section -3).
        let mut nbt = paper_flat_chunk();
        edit_section(&mut nbt, -3, |section| {
            let mut sky = vec![-1i8; LIGHT_BYTES];
            sky[0] = 0x0F;
            section.insert("SkyLight", Tag::ByteArray(sky));
        });
        expect_only(&nbt, Category::SkyLightLevel, 1, [1, -48, 0], ("0", "15"));

        // One block light nibble: section -4 goes from empty to data with level 1 at
        // x 0, y -64, z 0 (a state and a level difference).
        let mut nbt = paper_flat_chunk();
        edit_section(&mut nbt, -4, |section| {
            let mut block = vec![0i8; LIGHT_BYTES];
            block[0] = 0x01;
            section.insert("BlockLight", Tag::ByteArray(block));
            section.insert("starlight.blocklight_state", 2);
        });
        let report = report_against_plank(&nbt);
        let state = report.category(Category::BlockLightState).unwrap();
        assert_eq!((state.count, state.examples[0].section), (1, Some(-4)));
        let level = report.category(Category::BlockLightLevel).unwrap();
        assert_eq!(level.count, 1);
        assert_eq!(level.examples[0].block, Some([0, -64, 0]));
        assert_eq!(report.categories.len(), 2);
    }

    #[test]
    fn a_single_block_entity_in_nbt_is_reported() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut nbt = paper_flat_chunk();
        nbt.insert(
            "block_entities",
            Tag::List(vec![Tag::Compound(
                Compound::new()
                    .with("id", "minecraft:chest")
                    .with("x", 5)
                    .with("y", -61)
                    .with("z", 6),
            )]),
        );
        let values = ("minecraft:chest", "<missing>");
        let category = crate::diff::Category::BlockEntity;
        expect_only(&nbt, category, 1, [5, -61, 6], values);
    }

    fn temp_world(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("plank-worldlab-disk-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn write_paper_world(world: &Path, radius: i32) {
        write_paper_world_with(world, radius, &|_, _| {});
    }

    /// [`write_paper_world`] with `edit` applied to every chunk compound.
    fn write_paper_world_with(world: &Path, radius: i32, edit: &dyn Fn(ChunkCoord, &mut Compound)) {
        let dir = world.join("dimensions/minecraft/overworld/region");
        std::fs::create_dir_all(&dir).unwrap();
        let mut regions: BTreeMap<(i32, i32), RegionBuilder> = BTreeMap::new();
        for z in -radius - 1..=radius + 1 {
            for x in -radius - 1..=radius + 1 {
                let pos = ChunkCoord::new(x, z);
                let mut nbt = paper_flat_chunk();
                nbt.insert("xPos", x);
                nbt.insert("zPos", z);
                if x.abs() > radius || z.abs() > radius {
                    // The border of a pregenerated square: proto chunks.
                    nbt.insert("Status", "minecraft:structure_starts");
                }
                edit(pos, &mut nbt);
                let compression = if (x + z) % 2 == 0 {
                    Compression::Zlib
                } else {
                    Compression::Lz4
                };
                regions
                    .entry(pos.region())
                    .or_insert_with(RegionBuilder::new)
                    .chunk(pos, &nbt, compression);
            }
        }
        // A misplaced chunk: (radius + 3, 0) holding the NBT of (0, 0).
        let misplaced = ChunkCoord::new(radius + 3, 0);
        regions
            .entry(misplaced.region())
            .or_insert_with(RegionBuilder::new)
            .chunk(misplaced, &paper_flat_chunk(), Compression::None);
        for ((rx, rz), builder) in regions {
            std::fs::write(dir.join(format!("r.{rx}.{rz}.mca")), builder.build()).unwrap();
        }
        std::fs::write(world.join("level.dat"), b"").unwrap();
    }

    fn spec(radius: u32) -> WorldSpec {
        WorldSpec {
            version: "26.3".to_owned(),
            level_type: LevelType::Flat,
            seed: 1,
            generator_settings: None,
            structures: false,
            center: ChunkCoord::new(0, 0),
            radius,
        }
    }

    #[test]
    fn read_world_and_compare_with_plank() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let world = temp_world("compare");
        write_paper_world(&world, 2);
        let read = read_world(&world, OVERWORLD, None, "paper").unwrap();
        assert_eq!(read.chunks.len(), 25);
        assert_eq!(read.source.kind, SourceKind::PaperDisk);
        assert_eq!(read.source.details["full"], "25");
        // 24 proto chunks around the square and the misplaced chunk.
        assert_eq!(read.skipped.len(), 25);
        assert!(
            read.skipped
                .iter()
                .any(|s| s.reason == "status minecraft:structure_starts")
        );
        assert!(
            read.skipped
                .iter()
                .any(|s| s.reason.contains("NBT says (0, 0)"))
        );
        let filtered = read_world(&world, OVERWORLD, Some(&spec(1)), "paper").unwrap();
        assert_eq!((filtered.chunks.len(), filtered.skipped.len()), (9, 0));

        // Paper's flat world against Plank's generator: equal everywhere, light included.
        let report = compare_disk(
            &CompareDiskOptions {
                paper_world: world.clone(),
                plank: PlankSource::InProcess(spec(2)),
                dimension: OVERWORLD.to_owned(),
                filter: None,
                diff: DiffOptions::default(),
            },
            &KnownDifferences::default(),
        )
        .unwrap();
        assert_eq!(report.chunks_compared, 25);
        assert!(report.categories.is_empty(), "{:#?}", report.categories);
        assert_eq!(report.verdict(), crate::diff::Verdict::Equal);
        assert!(report.notes.iter().any(|n| n.contains("radius 2")));

        // A larger Plank square: chunks outside Paper's FULL area are Plank-only.
        let report = compare_disk(
            &CompareDiskOptions {
                paper_world: world.clone(),
                plank: PlankSource::InProcess(spec(3)),
                dimension: OVERWORLD.to_owned(),
                filter: None,
                diff: DiffOptions::default(),
            },
            &KnownDifferences::default(),
        )
        .unwrap();
        assert_eq!(report.only_right.len(), 49 - 25);
        assert!(report.notes.iter().any(|n| n.contains("not comparable")));
        // Paper's proto chunks inside the compared square are not comparable: counted.
        let skipped = report
            .category(crate::diff::Category::ChunkSkipped)
            .unwrap();
        assert_eq!(skipped.count, 24);
        assert_eq!(
            skipped.examples[0].left,
            "skipped: status minecraft:structure_starts"
        );
        assert!(report.category(crate::diff::Category::OnlyRight).is_none());
        assert_eq!(report.verdict(), crate::diff::Verdict::Different);
        let _ = std::fs::remove_dir_all(&world);
    }

    /// Without a known square (an Anvil world on both sides) the proto chunk rings are left
    /// out, but chunks that cannot be read still count.
    #[test]
    fn compare_disk_without_a_square() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let paper = temp_world("no-square-paper");
        let plank = temp_world("no-square-plank");
        write_paper_world(&paper, 2);
        write_paper_world(&plank, 2);
        let report = compare_disk(
            &CompareDiskOptions {
                paper_world: paper.clone(),
                plank: PlankSource::AnvilWorld(plank.clone()),
                dimension: OVERWORLD.to_owned(),
                filter: None,
                diff: DiffOptions::default(),
            },
            &KnownDifferences::default(),
        )
        .unwrap();
        assert_eq!(report.chunks_compared, 25);
        // Only the misplaced chunk (5, 0), unreadable on both sides.
        assert_eq!(report.categories.len(), 1, "{:#?}", report.categories);
        let skipped = report
            .category(crate::diff::Category::ChunkSkipped)
            .unwrap();
        assert_eq!((skipped.count, skipped.chunks_affected), (2, 1));
        assert_eq!(skipped.examples[0].chunk, ChunkCoord::new(5, 0));
        assert!(
            report
                .notes
                .iter()
                .any(|n| n.contains("48 partly generated chunks outside it ignored")),
            "{:?}",
            report.notes
        );
        let _ = std::fs::remove_dir_all(&paper);
        let _ = std::fs::remove_dir_all(&plank);
    }

    #[test]
    fn read_world_errors() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let world = temp_world("errors");
        std::fs::create_dir_all(&world).unwrap();
        assert!(read_world(&world, OVERWORLD, None, "paper").is_err());
        assert!(read_world(&world, "minecraft:nowhere", None, "paper").is_err());
        let _ = std::fs::remove_dir_all(&world);
    }

    fn saved_tick(id: &str, pos: [i32; 3], delay: i32, priority: i32) -> Tag {
        Tag::Compound(
            Compound::new()
                .with("i", id)
                .with("x", pos[0])
                .with("y", pos[1])
                .with("z", pos[2])
                .with("t", delay)
                .with("p", priority),
        )
    }

    #[test]
    fn saved_ticks_are_read_in_order() {
        let mut nbt = paper_flat_chunk();
        assert_eq!(normalize_ticks(&nbt).unwrap(), ChunkTicks::default());
        nbt.insert(
            "fluid_ticks",
            Tag::List(vec![
                saved_tick("minecraft:flowing_lava", [30, -60, 29], 30, 0),
                saved_tick("lava", [30, -60, 30], 30, 0),
                saved_tick("minecraft:water", [31, -59, 30], -2, 0),
            ]),
        );
        nbt.insert(
            "block_ticks",
            Tag::List(vec![saved_tick("minecraft:repeater", [3, -60, 4], 2, -1)]),
        );
        let ticks = normalize_ticks(&nbt).unwrap();
        let fluid: Vec<String> = ticks.fluid.iter().map(SavedTickEntry::describe).collect();
        assert_eq!(
            fluid,
            [
                "minecraft:flowing_lava (30, -60, 29) t=30 p=0",
                "minecraft:lava (30, -60, 30) t=30 p=0",
                "minecraft:water (31, -59, 30) t=-2 p=0",
            ]
        );
        assert_eq!(
            ticks.block[0].describe(),
            "minecraft:repeater (3, -60, 4) t=2 p=-1"
        );

        // Malformed lists fail; an id that is not a string is kept visible.
        let mut bad = paper_flat_chunk();
        bad.insert("block_ticks", Tag::from("x"));
        assert!(normalize_ticks(&bad).is_err());
        let mut missing = paper_flat_chunk();
        let entry = Compound::new()
            .with("i", "minecraft:stone")
            .with("x", 1)
            .with("y", 2)
            .with("z", 3)
            .with("t", 4);
        missing.insert("block_ticks", Tag::List(vec![Tag::Compound(entry)]));
        let error = format!("{:#}", normalize_ticks(&missing).unwrap_err());
        assert!(
            error.contains("block_ticks[0]") && error.contains("`p`"),
            "{error}"
        );
        let mut odd = paper_flat_chunk();
        let entry = Compound::new()
            .with("i", 7)
            .with("x", 1)
            .with("y", 2)
            .with("z", 3)
            .with("t", 4)
            .with("p", 0);
        odd.insert("fluid_ticks", Tag::List(vec![Tag::Compound(entry)]));
        assert_eq!(normalize_ticks(&odd).unwrap().fluid[0].id, "?7");
    }

    /// One saved tick changed in one chunk of Plank's Anvil world is one `ticks.fluid`
    /// difference at its block; tick lists are not compared against the generator.
    #[test]
    fn a_single_saved_tick_change_is_reported() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let ticks = |delay: i32| {
            Tag::List(vec![
                saved_tick("minecraft:water", [17, -60, 1], 5, 0),
                saved_tick("minecraft:flowing_water", [18, -60, 1], delay, 0),
            ])
        };
        let paper = temp_world("ticks-paper");
        let plank = temp_world("ticks-plank");
        let at = ChunkCoord::new(1, 0);
        write_paper_world_with(&paper, 1, &|pos, nbt| {
            if pos == at {
                nbt.insert("fluid_ticks", ticks(5));
            }
        });
        write_paper_world_with(&plank, 1, &|pos, nbt| {
            if pos == at {
                nbt.insert("fluid_ticks", ticks(4));
            }
        });
        let read = read_world(&paper, OVERWORLD, Some(&spec(1)), "paper").unwrap();
        let saved = read.ticks.as_ref().unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[&at].fluid.len(), 2);
        assert_eq!(
            read.ticks_at(ChunkCoord::new(0, 0)),
            Some(&ChunkTicks::default())
        );

        let compare = |plank_source| {
            compare_disk(
                &CompareDiskOptions {
                    paper_world: paper.clone(),
                    plank: plank_source,
                    dimension: OVERWORLD.to_owned(),
                    filter: Some(spec(1)),
                    diff: DiffOptions::default(),
                },
                &KnownDifferences::default(),
            )
            .unwrap()
        };
        let report = compare(PlankSource::AnvilWorld(plank.clone()));
        assert_eq!(report.categories.len(), 1, "{:#?}", report.categories);
        let category = report.category(crate::diff::Category::TicksFluid).unwrap();
        assert_eq!((category.count, category.chunks_affected), (1, 1));
        let e = &category.examples[0];
        assert_eq!((e.chunk, e.block), (at, Some([18, -60, 1])));
        assert_eq!(
            (e.left.as_str(), e.right.as_str()),
            (
                "minecraft:flowing_water (18, -60, 1) t=5 p=0",
                "minecraft:flowing_water (18, -60, 1) t=4 p=0"
            )
        );
        assert_eq!(e.note.as_deref(), Some("fluid_ticks[1]"));
        assert!(report.compared.contains(&crate::diff::Category::TicksBlock));

        // Against the in-process generator (no tick lists) the lists are not compared.
        let report = compare(PlankSource::InProcess(spec(1)));
        assert_eq!(report.verdict(), crate::diff::Verdict::Equal);
        assert!(!report.compared.contains(&crate::diff::Category::TicksFluid));
        assert!(
            report
                .notes
                .iter()
                .any(|n| n.starts_with("saved tick lists not compared"))
        );
        let _ = std::fs::remove_dir_all(&paper);
        let _ = std::fs::remove_dir_all(&plank);
    }
}
