//! The comparison model: a chunk reduced to plain, source-independent values.
//!
//! Every source (Paper's Anvil files, Plank's in-process generator, chunk packets from either
//! server) is normalized into [`NormalizedChunk`], so the differ never sees palettes, bit widths
//! or wire order:
//!
//! * block states as `minecraft:name[k=v,...]` with **every** property, sorted by name (air
//!   variants stay distinct);
//! * biomes as identifiers;
//! * the three client heightmaps as absolute Y of the first free block per column;
//! * light per light section (`sections + 2`) as the client would see it: [`LightState`];
//! * block entities as a sorted set;
//! * on disk only, per world: the saved scheduled tick lists of each chunk ([`ChunkTicks`],
//!   M9), kept in [`NormalizedWorld::ticks`] because only Anvil worlds carry them.
//!
//! **Owner: WP-B.** The type definitions are shared by every work package: do not change
//! existing fields or variants without agreeing with the other packages (adding `impl` blocks
//! and helpers is fine). The helpers marked "shared" are used by WP-C too.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::settings::WorldSpec;

/// Block states per section.
pub const SECTION_BLOCKS: usize = 4096;
/// Biome cells per section (4×4×4).
pub const SECTION_BIOMES: usize = 64;
/// Bytes of a light array.
pub const LIGHT_BYTES: usize = 2048;
/// Columns per chunk.
pub const COLUMNS: usize = 256;

/// A chunk position.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize,
)]
pub struct ChunkCoord {
    /// Chunk X.
    pub x: i32,
    /// Chunk Z.
    pub z: i32,
}

impl ChunkCoord {
    /// A chunk position.
    pub const fn new(x: i32, z: i32) -> Self {
        Self { x, z }
    }

    /// The chunk containing block column `(x, z)`.
    pub const fn of_block(x: i32, z: i32) -> Self {
        Self::new(x >> 4, z >> 4)
    }

    /// Region file coordinates (`r.<x>.<z>.mca`).
    pub const fn region(self) -> (i32, i32) {
        (self.x >> 5, self.z >> 5)
    }

    /// Index in the region header: `(x & 31) + (z & 31) * 32`.
    pub const fn region_index(self) -> usize {
        ((self.x & 31) + (self.z & 31) * 32).unsigned_abs() as usize
    }
}

impl fmt::Display for ChunkCoord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "({}, {})", self.x, self.z)
    }
}

/// Values of a section (block states or biomes) as a palette of names plus indices.
///
/// Invariant: `palette` has no duplicates; `indices` is empty when the palette has a single
/// entry (every value is `palette[0]`), otherwise it has one entry per value
/// ([`SECTION_BLOCKS`] or [`SECTION_BIOMES`]). Palette order carries no meaning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paletted {
    /// Distinct values.
    pub palette: Vec<String>,
    /// Index into `palette` per value; empty when the palette has one entry.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub indices: Vec<u16>,
}

impl Paletted {
    /// Every value equal to `value`.
    pub fn single(value: impl Into<String>) -> Self {
        Self {
            palette: vec![value.into()],
            indices: Vec::new(),
        }
    }

    /// Builds the palette in first-occurrence order (shared).
    pub fn from_values<S: AsRef<str>>(values: impl IntoIterator<Item = S>) -> Self {
        let mut palette: Vec<String> = Vec::new();
        let mut lookup: BTreeMap<String, u16> = BTreeMap::new();
        let mut indices = Vec::new();
        for value in values {
            let value = value.as_ref();
            let index = if let Some(&index) = lookup.get(value) {
                index
            } else {
                let index = u16::try_from(palette.len()).unwrap_or(u16::MAX);
                palette.push(value.to_owned());
                lookup.insert(value.to_owned(), index);
                index
            };
            indices.push(index);
        }
        if palette.len() <= 1 {
            indices.clear();
        }
        Self { palette, indices }
    }

    /// The value at `index` (shared).
    pub fn get(&self, index: usize) -> &str {
        let slot = self.slot(index);
        self.palette.get(slot).map_or("", String::as_str)
    }

    /// The palette slot of value `index` (0 for a single-entry palette).
    pub fn slot(&self, index: usize) -> usize {
        if self.indices.is_empty() {
            0
        } else {
            self.indices.get(index).map_or(0, |&i| usize::from(i))
        }
    }

    /// Builds the canonical form from a source palette (possibly with duplicate or unused
    /// entries) and one source palette index per value: distinct values in first-occurrence
    /// order, exactly like [`Paletted::from_values`] on the expanded values, without a string
    /// lookup per value. `None` if an index is outside `palette`.
    pub fn from_palette_indices<S: AsRef<str>>(palette: &[S], indices: &[u32]) -> Option<Self> {
        // Source slot → first source slot with the same text.
        let mut first_of: Vec<usize> = Vec::with_capacity(palette.len());
        let mut by_text: BTreeMap<&str, usize> = BTreeMap::new();
        for (slot, value) in palette.iter().enumerate() {
            first_of.push(*by_text.entry(value.as_ref()).or_insert(slot));
        }
        let mut new_slot: Vec<Option<u16>> = vec![None; palette.len()];
        let mut out = Self {
            palette: Vec::new(),
            indices: Vec::with_capacity(indices.len()),
        };
        for &index in indices {
            let source = *first_of.get(usize::try_from(index).ok()?)?;
            let slot = if let Some(slot) = new_slot[source] {
                slot
            } else {
                let slot = u16::try_from(out.palette.len()).ok()?;
                out.palette.push(palette[source].as_ref().to_owned());
                new_slot[source] = Some(slot);
                slot
            };
            out.indices.push(slot);
        }
        if out.palette.len() <= 1 {
            out.indices.clear();
        }
        Some(out)
    }

    /// Checks the invariants for a container of `size` values: a non-empty palette, no
    /// indices for a single entry, otherwise exactly `size` indices inside the palette. A
    /// container that breaks them (e.g. from a hand-edited dump) could hide differences,
    /// because [`Paletted::slot`] reads missing indices as slot 0.
    pub fn check(&self, size: usize) -> Result<(), String> {
        let entries = self.palette.len();
        match (entries, self.indices.len()) {
            (0, _) => Err("empty palette".to_owned()),
            (1, 0) => Ok(()),
            (1, n) => Err(format!("single-entry palette with {n} indices")),
            (_, n) if n != size => Err(format!("{n} indices for {size} values")),
            _ => match self.indices.iter().find(|&&i| usize::from(i) >= entries) {
                Some(bad) => Err(format!("index {bad} outside a palette of {entries}")),
                None => Ok(()),
            },
        }
    }
}

/// The grid of a section's main biome container.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BiomeGrid {
    /// 4×4×4 cells (index `y << 4 | z << 2 | x`): a 26.3 section, or noise biomes.
    #[default]
    Cells,
    /// One biome per block (index `y << 8 | z << 4 | x`): a 26.4 section.
    Blocks,
}

impl BiomeGrid {
    /// Entries of one section on this grid.
    pub const fn size(self) -> usize {
        match self {
            Self::Cells => SECTION_BIOMES,
            Self::Blocks => SECTION_BLOCKS,
        }
    }
}

/// One 16×16×16 section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedSection {
    /// Section Y (block Y >> 4).
    pub y: i32,
    /// [`SECTION_BLOCKS`] canonical block states; index `y << 8 | z << 4 | x`.
    pub blocks: Paletted,
    /// Biome identifiers, [`BiomeGrid::size`] of them: 4×4×4 cells in 26.3 (index
    /// `y << 4 | z << 2 | x`) or the 26.4 per-block 16×16×16 container (index
    /// `y << 8 | z << 4 | x`).
    pub biomes: Paletted,
    /// The grid of `biomes`.
    #[serde(default)]
    pub biome_grid: BiomeGrid,
    /// The 26.4 noise biome cells (4×4×4), when the source still stores them: only a proto
    /// chunk keeps them on disk (`noise_biomes`), a full chunk has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noise_biomes: Option<Paletted>,
    /// Non-air block count, when the source states it (packets, Plank) or derives it (disk).
    pub non_air: Option<u16>,
    /// Fluid count, likewise.
    pub fluids: Option<u16>,
}

/// One light section as the client sees it (`ClientboundLightUpdatePacketData`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "data", rename_all = "snake_case")]
pub enum LightState {
    /// No bit set: the client keeps whatever it has (no data).
    Null,
    /// The "empty" bit: all zero.
    Empty,
    /// The mask bit and [`LIGHT_BYTES`] bytes (vanilla nibble order), even if all zero.
    /// Serialized as base64 (keeps dumps small).
    Data(#[serde(with = "base64_bytes")] Vec<u8>),
}

/// Serde for byte vectors as standard base64 strings.
mod base64_bytes {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(bytes))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(deserializer)?;
        STANDARD.decode(text).map_err(serde::de::Error::custom)
    }
}

impl LightState {
    /// The light level of block index `y << 8 | z << 4 | x`: `None` for [`LightState::Null`]
    /// (shared).
    pub fn level(&self, index: usize) -> Option<u8> {
        match self {
            Self::Null => None,
            Self::Empty => Some(0),
            Self::Data(bytes) => bytes
                .get(index >> 1)
                .map(|byte| (byte >> (4 * (index & 1))) & 0x0F),
        }
    }

    /// `null`, `empty` or `data` (reports).
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Empty => "empty",
            Self::Data(_) => "data",
        }
    }
}

/// Light of a chunk: one entry per light section, index 0 = section `min_section_y - 1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkLight {
    /// Sky light (`sections + 2` entries; all [`LightState::Null`] without skylight).
    pub sky: Vec<LightState>,
    /// Block light (`sections + 2` entries).
    pub block: Vec<LightState>,
}

/// The heightmaps sent to the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum HeightmapType {
    /// `WORLD_SURFACE` (network id 1).
    WorldSurface,
    /// `MOTION_BLOCKING` (network id 4).
    MotionBlocking,
    /// `MOTION_BLOCKING_NO_LEAVES` (network id 5).
    MotionBlockingNoLeaves,
}

impl HeightmapType {
    /// The client heightmaps.
    pub const CLIENT: [Self; 3] = [
        Self::WorldSurface,
        Self::MotionBlocking,
        Self::MotionBlockingNoLeaves,
    ];

    /// `Heightmap.Types` network id.
    pub const fn network_id(self) -> i32 {
        match self {
            Self::WorldSurface => 1,
            Self::MotionBlocking => 4,
            Self::MotionBlockingNoLeaves => 5,
        }
    }

    /// The type with this network id, if it is a client heightmap.
    pub const fn from_network_id(id: i32) -> Option<Self> {
        match id {
            1 => Some(Self::WorldSurface),
            4 => Some(Self::MotionBlocking),
            5 => Some(Self::MotionBlockingNoLeaves),
            _ => None,
        }
    }

    /// The key in the chunk NBT `Heightmaps` compound.
    pub const fn disk_name(self) -> &'static str {
        match self {
            Self::WorldSurface => "WORLD_SURFACE",
            Self::MotionBlocking => "MOTION_BLOCKING",
            Self::MotionBlockingNoLeaves => "MOTION_BLOCKING_NO_LEAVES",
        }
    }

    /// The type with this NBT key, if it is a client heightmap.
    pub fn from_disk_name(name: &str) -> Option<Self> {
        Self::CLIENT.into_iter().find(|t| t.disk_name() == name)
    }
}

/// A block entity.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct NormalizedBlockEntity {
    /// Local X (0–15).
    pub x: u8,
    /// Absolute Y.
    pub y: i32,
    /// Local Z (0–15).
    pub z: u8,
    /// Type identifier, e.g. `minecraft:chest`.
    pub kind: String,
    /// Canonical text of the NBT (compound keys sorted), without `id`/`x`/`y`/`z`/
    /// `keepPacked`; `None` when the source has none. Disk NBT and network update tags are
    /// different by design, so the differ compares it only between sources of the same kind.
    pub nbt: Option<String>,
}

/// A chunk reduced to comparable values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedChunk {
    /// Position.
    pub pos: ChunkCoord,
    /// Generation status, e.g. `minecraft:full` (sources other than disk always say full).
    pub status: String,
    /// Section Y of `sections[0]`.
    pub min_section_y: i32,
    /// Every section of the build height, bottom first (missing ones filled with air and the
    /// default biome, as vanilla reads them).
    pub sections: Vec<NormalizedSection>,
    /// Client heightmaps: [`COLUMNS`] absolute Y values (index `x + z * 16`) of the first free
    /// block; the world bottom for an empty column.
    pub heightmaps: BTreeMap<HeightmapType, Vec<i32>>,
    /// Light as the client would see it; `None` when unknown (e.g. Paper would relight the
    /// chunk before sending it).
    pub light: Option<ChunkLight>,
    /// Block entities, sorted.
    pub block_entities: Vec<NormalizedBlockEntity>,
    /// Positions generation marked for post-processing that nobody processed yet. Vanilla
    /// applies them when a chunk is first loaded with its neighbours; a chunk saved before that
    /// (a pregenerated world nobody walked) still holds them. Sources that cannot say report 0.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pending_post_processing: u32,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde's `skip_serializing_if` passes a reference
fn is_zero(value: &u32) -> bool {
    *value == 0
}

impl NormalizedChunk {
    /// The canonical block state at absolute block position `(x, y, z)`, if the position lies
    /// in this chunk's sections (shared).
    pub fn block_at(&self, [x, y, z]: [i32; 3]) -> Option<&str> {
        if ChunkCoord::of_block(x, z) != self.pos {
            return None;
        }
        let section = usize::try_from((y >> 4) - self.min_section_y).ok()?;
        let section = self.sections.get(section)?;
        let local = |v: i32| usize::try_from(v & 15).unwrap_or_default();
        Some(
            section
                .blocks
                .get((local(y) << 8) | (local(z) << 4) | local(x)),
        )
    }
}

/// One saved scheduled tick: an entry of a chunk's `block_ticks` or `fluid_ticks` list (M9
/// design D3, D23).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SavedTickEntry {
    /// The tick's type as stored (`i`): a block id in `block_ticks`, a fluid id in
    /// `fluid_ticks` (`minecraft:flowing_water` and `minecraft:water` are different types).
    pub id: String,
    /// Absolute block position (`x`, `y`, `z`).
    pub pos: [i32; 3],
    /// Delay in game ticks from the save (`t`; saved ticks that are overdue are negative).
    pub delay: i32,
    /// Priority (`p`, -3 = extremely high .. 3 = extremely low).
    pub priority: i32,
}

impl SavedTickEntry {
    /// `minecraft:water (1, -60, 2) t=5 p=0`, for examples.
    pub fn describe(&self) -> String {
        let [x, y, z] = self.pos;
        format!(
            "{} ({x}, {y}, {z}) t={} p={}",
            self.id, self.delay, self.priority
        )
    }
}

/// The saved tick lists of one chunk, each in stored order (the order is part of the
/// comparison: it decides which tick runs first after a load).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkTicks {
    /// `block_ticks`.
    pub block: Vec<SavedTickEntry>,
    /// `fluid_ticks`.
    pub fluid: Vec<SavedTickEntry>,
}

impl ChunkTicks {
    /// No saved tick.
    pub const EMPTY: Self = Self {
        block: Vec::new(),
        fluid: Vec::new(),
    };

    /// Whether both lists are empty.
    pub fn is_empty(&self) -> bool {
        self.block.is_empty() && self.fluid.is_empty()
    }
}

/// Where a normalized world comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    /// Paper's Anvil world.
    PaperDisk,
    /// Chunk packets sent by Paper.
    PaperNet,
    /// Plank's generator, in-process.
    PlankInProcess,
    /// A normalized dump (`worldlab plank-gen`).
    PlankDump,
    /// Plank's Anvil world (after M3).
    PlankAnvil,
    /// Chunk packets sent by Plank.
    PlankNet,
}

impl SourceKind {
    /// Whether two sources describe chunks the same way (disk vs disk, network vs network),
    /// which decides whether block entity NBT is comparable.
    pub const fn same_family(self, other: Self) -> bool {
        self.is_network() == other.is_network()
    }

    /// Whether the source is chunk packets.
    pub const fn is_network(self) -> bool {
        matches!(self, Self::PaperNet | Self::PlankNet)
    }

    /// The serialized name (`paper_disk`, `plank_in_process`, ...), for reports.
    pub const fn name(self) -> &'static str {
        match self {
            Self::PaperDisk => "paper_disk",
            Self::PaperNet => "paper_net",
            Self::PlankInProcess => "plank_in_process",
            Self::PlankDump => "plank_dump",
            Self::PlankAnvil => "plank_anvil",
            Self::PlankNet => "plank_net",
        }
    }
}

/// Description of a source, for reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceInfo {
    /// Kind.
    pub kind: SourceKind,
    /// Short label used in reports (`paper`, `plank`).
    pub label: String,
    /// Free-form facts (paths, versions, generator, ...).
    pub details: BTreeMap<String, String>,
}

/// A chunk present in a source but not comparable (not FULL, unreadable, ...).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedChunk {
    /// Position.
    pub pos: ChunkCoord,
    /// Why (e.g. `status minecraft:features`, `zlib: ...`).
    pub reason: String,
    /// The chunk is stored but not fully generated (a status before FULL, like the ring of
    /// proto chunks around a pregenerated square), as opposed to unreadable or malformed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unfinished: bool,
}

/// All comparable chunks of one source.
#[derive(Debug, Clone)]
pub struct NormalizedWorld {
    /// Where the chunks come from.
    pub source: SourceInfo,
    /// Dimension identifier.
    pub dimension: String,
    /// Section Y of the lowest section.
    pub min_section_y: i32,
    /// Sections per chunk.
    pub section_count: usize,
    /// FULL chunks.
    pub chunks: BTreeMap<ChunkCoord, NormalizedChunk>,
    /// Chunks that exist but cannot be compared.
    pub skipped: Vec<SkippedChunk>,
    /// The saved tick lists of the FULL chunks, when the source stores them (Anvil worlds read
    /// by [`crate::disk::read_world`]); `None` for sources without tick lists (the generator,
    /// dumps, chunk packets). A FULL chunk without an entry has empty lists.
    pub ticks: Option<BTreeMap<ChunkCoord, ChunkTicks>>,
}

impl NormalizedWorld {
    /// An empty world without tick lists.
    pub fn new(
        source: SourceInfo,
        dimension: impl Into<String>,
        min_section_y: i32,
        section_count: usize,
    ) -> Self {
        Self {
            source,
            dimension: dimension.into(),
            min_section_y,
            section_count,
            chunks: BTreeMap::new(),
            skipped: Vec::new(),
            ticks: None,
        }
    }

    /// Drops chunks (skipped entries and tick lists too) outside the square of `spec`.
    pub fn retain_square(&mut self, spec: &WorldSpec) {
        self.chunks.retain(|&pos, _| spec.contains(pos));
        self.skipped.retain(|s| spec.contains(s.pos));
        if let Some(ticks) = &mut self.ticks {
            ticks.retain(|&pos, _| spec.contains(pos));
        }
    }

    /// The saved tick lists of the chunk at `pos`: `None` when the source stores none, empty
    /// lists for a chunk without an entry.
    pub fn ticks_at(&self, pos: ChunkCoord) -> Option<&ChunkTicks> {
        self.ticks
            .as_ref()
            .map(|ticks| ticks.get(&pos).unwrap_or(&NO_TICKS))
    }
}

/// The lists of a chunk without saved ticks (a `static`: `Vec` values are not promoted).
static NO_TICKS: ChunkTicks = ChunkTicks::EMPTY;

/// The canonical name of a global block state id, `minecraft:name[k=v,...]` with every
/// property sorted by name; `None` for an unknown id (shared).
pub fn canonical_state_name(state: u16) -> Option<String> {
    let block = plank_data::blocks::block_of_state(state)?;
    if block.properties.is_empty() {
        return Some(block.name.to_owned());
    }
    let values = block.value_indices(state)?;
    // `Block::properties` is sorted by name (plank-data invariant).
    let props: Vec<String> = block
        .properties
        .iter()
        .zip(values)
        .map(|(p, v)| format!("{}={}", p.name, p.values[v]))
        .collect();
    Some(format!("{}[{}]", block.name, props.join(",")))
}

/// Unpacks `count` values of `bits` bits from `words` without spanning (vanilla
/// `SimpleBitStorage`, LSB first). Missing words read as zero; `bits == 0` gives zeros
/// (shared).
pub fn unpack(words: &[u64], bits: u32, count: usize) -> Vec<u32> {
    if bits == 0 || bits > 32 {
        return vec![0; count];
    }
    let per_word = 64 / bits as usize;
    let mask = if bits == 32 {
        u64::from(u32::MAX)
    } else {
        (1u64 << bits) - 1
    };
    (0..count)
        .map(|i| {
            let word = words.get(i / per_word).copied().unwrap_or(0);
            let shift = (i % per_word) * bits as usize;
            u32::try_from((word >> shift) & mask).unwrap_or(0)
        })
        .collect()
}

/// Decodes a packed heightmap into [`COLUMNS`] absolute Y values: entries are
/// `ceil_log2(height + 1)` bits wide and hold `first free Y - min_y` (shared).
pub fn decode_heightmap(words: &[u64], min_y: i32, height: usize) -> Vec<i32> {
    let bits = plank_world::ceil_log2(u32::try_from(height + 1).unwrap_or(u32::MAX));
    unpack(words, bits, COLUMNS)
        .into_iter()
        .map(|v| min_y.saturating_add(i32::try_from(v).unwrap_or(i32::MAX)))
        .collect()
}

/// Reinterprets Java `long[]` values as `u64` words (shared).
#[allow(clippy::cast_sign_loss)]
pub fn words_from_longs(longs: &[i64]) -> Vec<u64> {
    longs.iter().map(|&l| l as u64).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_names_list_every_property() {
        assert_eq!(canonical_state_name(0).as_deref(), Some("minecraft:air"));
        assert_eq!(
            canonical_state_name(9).as_deref(),
            Some("minecraft:grass_block[snowy=false]")
        );
        assert_eq!(
            canonical_state_name(5545).as_deref(),
            Some("minecraft:chest[facing=north,type=left,waterlogged=true]")
        );
    }

    #[test]
    fn paletted_round_trip() {
        let values = ["a", "b", "a", "c"];
        let p = Paletted::from_values(values);
        assert_eq!(p.palette, ["a", "b", "c"]);
        assert_eq!((0..4).map(|i| p.get(i)).collect::<Vec<_>>(), values);
        let single = Paletted::from_values(["x"; 64]);
        assert!(single.indices.is_empty());
        assert_eq!(single.get(63), "x");
    }

    #[test]
    fn palette_indices_match_from_values() {
        // Duplicate and unused source entries, first value not at slot 0 (Paper's order).
        let palette = ["b", "a", "unused", "b"];
        let indices = [1, 0, 3, 1, 0];
        let p = Paletted::from_palette_indices(&palette, &indices).unwrap();
        assert_eq!(p.palette, ["a", "b"]);
        assert_eq!(p.indices, [0, 1, 1, 0, 1]);
        let expanded: Vec<&str> = indices.iter().map(|&i| palette[i as usize]).collect();
        assert_eq!(p, Paletted::from_values(expanded));
        // One distinct value: no indices.
        let single = Paletted::from_palette_indices(&["x", "x"], &[0, 1, 1]).unwrap();
        assert_eq!(single, Paletted::single("x"));
        assert_eq!(single.slot(2), 0);
        // Out of range.
        assert!(Paletted::from_palette_indices(&["x"], &[1]).is_none());
    }

    #[test]
    fn light_data_serializes_as_base64() {
        let state = LightState::Data(vec![0xFF, 0x00, 0x7F]);
        let json = serde_json::to_string(&state).unwrap();
        assert_eq!(json, r#"{"state":"data","data":"/wB/"}"#);
        assert_eq!(serde_json::from_str::<LightState>(&json).unwrap(), state);
        let empty = serde_json::to_string(&LightState::Empty).unwrap();
        assert_eq!(empty, r#"{"state":"empty"}"#);
        assert_eq!(
            serde_json::from_str::<LightState>(&empty).unwrap(),
            LightState::Empty
        );
    }

    #[test]
    fn flat_heightmap_decodes_to_minus_60() {
        // Paper's flat chunk (0, 0): every entry 4 (9 bits, 7 per long).
        let mut longs = vec![0x0100_8040_2010_0804_i64; 36];
        longs.push(0x0000_0000_2010_0804);
        let decoded = decode_heightmap(&words_from_longs(&longs), -64, 384);
        assert_eq!(decoded, vec![-60; COLUMNS]);
    }

    #[test]
    fn light_levels() {
        let mut bytes = vec![0u8; LIGHT_BYTES];
        bytes[0] = 0x7F;
        let data = LightState::Data(bytes);
        assert_eq!(data.level(0), Some(15));
        assert_eq!(data.level(1), Some(7));
        assert_eq!(LightState::Empty.level(5), Some(0));
        assert_eq!(LightState::Null.level(5), None);
    }
}
