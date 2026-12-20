//! Paletted containers with vanilla's palette strategies (`PalettedContainer` + `Strategy`),
//! plus their disk form (R14 on load, R22 on save).

use std::collections::HashMap;

use plank_data::GameVersion;

use crate::{BitStorage, ceil_log2};

/// What a container stores; decides entry count and palette thresholds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerKind {
    /// 16×16×16 block states.
    BlockStates,
    /// 4×4×4 biomes (64 entries): a 26.3 section, and 26.4's *noise* biomes while a chunk is
    /// being generated (`Strategy.createForNoiseBiomes`).
    Biomes,
    /// 16×16×16 biomes, one per block (4096 entries): a 26.4 section
    /// (`Strategy.createForBiomes`).
    BlockBiomes,
}

impl ContainerKind {
    /// The biome container of a stored section in `version`: 64 entries for 26.3, 4096 for
    /// 26.4. This is the one place that decides it; every producer of a section's biome
    /// container (world creation, the generation step's upscale, the disk codec) asks here.
    pub const fn section_biomes(version: GameVersion) -> Self {
        match version {
            GameVersion::V26_3 => Self::Biomes,
            GameVersion::V26_4 => Self::BlockBiomes,
        }
    }

    /// The noise-biome container of generation: 64 entries in both versions, read through
    /// the zoom (26.3) or by the 26.4 upscale step.
    pub const fn noise_biomes() -> Self {
        Self::Biomes
    }

    /// Whether this container holds biomes.
    pub const fn is_biomes(self) -> bool {
        matches!(self, Self::Biomes | Self::BlockBiomes)
    }

    /// Number of entries (4096 for block states and 26.4 biomes, 64 for noise biomes).
    pub const fn size(self) -> usize {
        match self {
            Self::BlockStates | Self::BlockBiomes => 4096,
            Self::Biomes => 64,
        }
    }

    /// Bits per axis of the index (4 for block states and 26.4 biomes, 2 for noise biomes).
    pub const fn axis_bits(self) -> u32 {
        match self {
            Self::BlockStates | Self::BlockBiomes => 4,
            Self::Biomes => 2,
        }
    }

    /// Bits per entry of the disk `data` array for a palette of `n` entries (vanilla
    /// `Configuration.bitsInStorage`, V `Strategy.java:33-63`): 0 for a single entry; block
    /// states use at least 4 bits; otherwise `ceil_log2(n)`, also past the in-memory global
    /// threshold (the disk form keeps a palette even when memory does not).
    pub const fn disk_bits(self, n: usize) -> u32 {
        let bits = if n <= 1 { 0 } else { (n - 1).bit_width() };
        match (self, bits) {
            (Self::BlockStates, 1..=4) => 4,
            _ => bits,
        }
    }

    /// Size of the global id space: total block states or biome registry entries.
    fn global_size(self) -> u32 {
        match self {
            Self::BlockStates => plank_data::blocks::STATE_COUNT,
            Self::Biomes | Self::BlockBiomes => {
                let biomes = plank_data::registry::synced_registry("minecraft:worldgen/biome")
                    .map_or(1, plank_data::Registry::len);
                u32::try_from(biomes).unwrap_or(u32::MAX)
            }
        }
    }

    /// The palette and storage width vanilla picks in memory for `palette_size` distinct
    /// values.
    fn configuration(self, palette_size: usize) -> (PaletteType, u32) {
        let requested = ceil_log2(u32::try_from(palette_size).unwrap_or(u32::MAX));
        if requested == 0 {
            return (PaletteType::Single, 0);
        }
        let global = || (PaletteType::Global, ceil_log2(self.global_size()));
        match self {
            Self::BlockStates => match requested {
                1..=4 => (PaletteType::Linear, 4),
                5..=8 => (PaletteType::HashMap, requested),
                _ => global(),
            },
            Self::Biomes => match requested {
                1..=3 => (PaletteType::Linear, requested),
                _ => global(),
            },
            Self::BlockBiomes => match requested {
                1..=4 => (PaletteType::Linear, requested),
                5..=8 => (PaletteType::HashMap, requested),
                _ => global(),
            },
        }
    }

    /// Index of `(x, y, z)` within the container: `(y << a | z) << a | x`.
    pub const fn index(self, x: usize, y: usize, z: usize) -> usize {
        let a = self.axis_bits();
        debug_assert!(
            x < (1 << a) && y < (1 << a) && z < (1 << a),
            "container coordinates out of range"
        );
        (((y << a) | z) << a) | x
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaletteType {
    Single,
    Linear,
    HashMap,
    Global,
}

/// The palette of a container, as written on the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Palette {
    /// Every entry has this global id (0 bits of storage).
    Single(u32),
    /// Storage holds indices into this list of global ids (linear or hash-map palette; the
    /// wire form is identical). Entries loaded from disk keep their disk order, including
    /// duplicates and unused entries, because vanilla and Paper send them that way.
    Indirect(Vec<u32>),
    /// Storage holds global ids directly.
    Global,
}

/// A container in its disk form: the `palette` list (global ids, translated to and from names
/// by the codec) and the optional `data` long array.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskContainer {
    /// Palette entries as global ids, in disk order.
    pub palette: Vec<u32>,
    /// Packed palette indices; `None` for a single-entry palette.
    pub data: Option<Vec<u64>>,
}

/// Why [`PalettedContainer::from_disk`] refused a disk container. The codec reports the chunk
/// as corrupt (R14): guessing would silently change terrain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PaletteError {
    /// The palette has no entries.
    #[error("empty palette")]
    EmptyPalette,
    /// A palette with more than one entry came without `data`.
    #[error("a palette of {palette_len} entries has no data")]
    MissingData {
        /// Number of palette entries.
        palette_len: usize,
    },
    /// `data` does not have exactly the number of longs the palette size implies.
    #[error("expected {expected} longs of data, got {actual}")]
    WrongDataLength {
        /// Longs required.
        expected: usize,
        /// Longs supplied.
        actual: usize,
    },
    /// `data` refers to a palette entry that does not exist.
    #[error("palette index {index} out of range for a palette of {palette_len} entries")]
    IndexOutOfRange {
        /// The offending index.
        index: u32,
        /// Number of palette entries.
        palette_len: usize,
    },
}

/// A paletted container of global ids (block states or biomes).
///
/// Writes keep the representation vanilla would have: a new value is appended to the palette
/// while there is room; when the palette is full the container grows one bit and the new
/// palette lists the stored values in index order of first occurrence (unused entries dropped,
/// duplicates merged), then the new value, like vanilla's `onResize` and `Data.copyFrom`.
/// (Vanilla never shrinks a container on its own; neither does this one.)
#[derive(Debug, Clone)]
pub struct PalettedContainer {
    kind: ContainerKind,
    palette: Palette,
    storage: BitStorage,
    /// The last `(global id, palette index)` that [`PalettedContainer::set`] resolved, or
    /// [`PalettedContainer::NO_LAST_SET`]: a run of writes of one id then costs one palette
    /// search, not one per block. Only an indirect palette uses it; every palette change
    /// clears it (see the `last_set` assignments in `set_many`, `grow` and `grow_flat`).
    last_set: (u32, u32),
}

impl PartialEq for PalettedContainer {
    /// The cached lookup is derived state: two containers with the same kind, palette and
    /// storage are equal whether or not either remembers a write.
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind && self.palette == other.palette && self.storage == other.storage
    }
}

impl Eq for PalettedContainer {}

impl PalettedContainer {
    /// No cached palette lookup.
    const NO_LAST_SET: (u32, u32) = (0, u32::MAX);

    /// A container where every entry is `value`.
    pub fn filled(kind: ContainerKind, value: u32) -> Self {
        Self {
            kind,
            palette: Palette::Single(value),
            storage: BitStorage::new(0, kind.size()),
            last_set: Self::NO_LAST_SET,
        }
    }

    /// Builds a container holding `values` in index order, packed directly: the palette is
    /// the distinct values in first-occurrence order and the storage holds each entry's
    /// palette index (or the value itself for a global palette), exactly the container that
    /// setting every cell in index order produces. Fewer values than the container holds
    /// are padded with the first value, as setting that many cells leaves the rest at it.
    pub fn from_values(kind: ContainerKind, values: &[u32]) -> Self {
        assert!(!values.is_empty(), "a container needs at least one value");
        assert!(
            values.len() <= kind.size(),
            "more values than a container holds"
        );
        let first = values[0];
        // One pass over the values: the first-occurrence palette and each cell's position in
        // it. Cells past `values` are `first`, whose position is 0.
        let mut palette: Vec<u32> = Vec::new();
        let mut indices: Vec<u32> = Vec::with_capacity(kind.size());
        for &value in values {
            let index = if let Some(index) = palette.iter().position(|&id| id == value) {
                index
            } else {
                palette.push(value);
                palette.len() - 1
            };
            indices.push(u32::try_from(index).unwrap_or_default());
        }
        indices.resize(kind.size(), 0);
        let (palette_type, bits) = kind.configuration(palette.len());
        match palette_type {
            PaletteType::Single => Self::filled(kind, first),
            PaletteType::Linear | PaletteType::HashMap => {
                let mut storage = BitStorage::new(bits, kind.size());
                storage.repack_reusing(bits, &indices, false);
                Self {
                    kind,
                    palette: Palette::Indirect(palette),
                    storage,
                    last_set: Self::NO_LAST_SET,
                }
            }
            PaletteType::Global => {
                // A global storage holds ids, not positions: map the recorded positions
                // through the palette in place, then pack.
                for index in &mut indices {
                    *index = palette.get(*index as usize).copied().unwrap_or_default();
                }
                let mut storage = BitStorage::new(bits, kind.size());
                storage.repack_reusing(bits, &indices, false);
                Self {
                    kind,
                    palette: Palette::Global,
                    storage,
                    last_set: Self::NO_LAST_SET,
                }
            }
        }
    }

    /// Builds a container from its disk form (R14, vanilla `PalettedContainer.unpack`).
    ///
    /// `palette` holds global ids (the codec resolves names first). A single entry makes a
    /// single-valued container and `data` is ignored. Otherwise `data` must hold exactly the
    /// longs for [`ContainerKind::disk_bits`] and every index must be inside the palette.
    ///
    /// When the in-memory configuration has the same width as the disk (blocks up to 256
    /// entries, biomes up to 8), the palette is kept in disk order and the longs verbatim,
    /// padding bits included, so the wire form equals what vanilla and Paper send for the same
    /// data. Larger palettes are repacked to global ids, as vanilla does.
    pub fn from_disk(
        kind: ContainerKind,
        palette: Vec<u32>,
        data: Option<Vec<u64>>,
    ) -> Result<Self, PaletteError> {
        let palette_len = palette.len();
        match palette.as_slice() {
            [] => return Err(PaletteError::EmptyPalette),
            [single] => return Ok(Self::filled(kind, *single)),
            _ => {}
        }
        let Some(words) = data else {
            return Err(PaletteError::MissingData { palette_len });
        };
        let disk_bits = kind.disk_bits(palette_len);
        let disk = BitStorage::from_words(disk_bits, kind.size(), words).map_err(|wrong| {
            PaletteError::WrongDataLength {
                expected: wrong.expected,
                actual: wrong.actual,
            }
        })?;
        if let Some(index) = disk.iter().find(|&index| index as usize >= palette_len) {
            return Err(PaletteError::IndexOutOfRange { index, palette_len });
        }

        let (palette_type, memory_bits) = kind.configuration(palette_len);
        if palette_type != PaletteType::Global && memory_bits == disk_bits {
            return Ok(Self {
                kind,
                palette: Palette::Indirect(palette),
                storage: disk,
                last_set: Self::NO_LAST_SET,
            });
        }
        let mut storage = BitStorage::new(memory_bits, kind.size());
        let global = palette_type == PaletteType::Global;
        for (i, index) in disk.iter().enumerate() {
            // Indices were checked against the palette above.
            let value = if global {
                palette[index as usize]
            } else {
                index
            };
            storage.set(i, value);
        }
        Ok(Self {
            kind,
            palette: if global {
                Palette::Global
            } else {
                Palette::Indirect(palette)
            },
            storage,
            last_set: Self::NO_LAST_SET,
        })
    }

    /// The disk form of the container (R22: Moonrise's `pack`, M:36860-36930).
    ///
    /// Used palette indices are numbered by first occurrence (U of them). A single used value
    /// is written alone, without data. If the palette is indirect, every entry is used and the
    /// disk width for U entries equals the storage width, the in-memory palette is written in
    /// order and the longs verbatim; otherwise the first-occurrence palette is written,
    /// repacked at the disk width (at least 4 bits for blocks).
    ///
    /// This is the only place that decides the saved palette order (concern C1): Paper keeps
    /// the loaded order, so unedited sections re-save byte-identical.
    pub fn to_disk(&self) -> DiskContainer {
        let ids = match &self.palette {
            Palette::Single(value) => {
                return DiskContainer {
                    palette: vec![*value],
                    data: None,
                };
            }
            Palette::Indirect(ids) if ids.len() == 1 => {
                return DiskContainer {
                    palette: ids.clone(),
                    data: None,
                };
            }
            Palette::Indirect(ids) => Some(ids.as_slice()),
            Palette::Global => None,
        };
        let value_of = |raw: u32| match ids {
            Some(ids) => ids.get(raw as usize).copied().unwrap_or_default(),
            None => raw,
        };

        let (used, reencoded) = first_occurrence(&self.storage);
        if used.len() <= 1 {
            return DiskContainer {
                palette: vec![value_of(used.first().copied().unwrap_or_default())],
                data: None,
            };
        }
        let bits = self.kind.disk_bits(used.len());
        if let Some(ids) = ids
            && used.len() == ids.len()
            && bits == self.storage.bits()
        {
            return DiskContainer {
                palette: ids.to_vec(),
                data: Some(self.storage.words().to_vec()),
            };
        }
        let mut packed = BitStorage::new(bits, self.kind.size());
        for (i, index) in reencoded.into_iter().enumerate() {
            packed.set(i, index);
        }
        DiskContainer {
            palette: used.into_iter().map(value_of).collect(),
            data: Some(packed.into_words()),
        }
    }

    /// The container kind.
    pub fn kind(&self) -> ContainerKind {
        self.kind
    }

    /// This container on 26.4's block grid: a noise container's 4×4×4 cells written to the 64
    /// blocks each covers (a uniform field's upscale), a block container cloned unchanged.
    #[must_use]
    pub fn to_block_biomes(&self) -> Self {
        if self.kind != ContainerKind::Biomes {
            return self.clone();
        }
        let mut values = Vec::with_capacity(4096);
        for y in 0..16 {
            for z in 0..16 {
                for x in 0..16 {
                    values.push(self.get(ContainerKind::Biomes.index(x >> 2, y >> 2, z >> 2)));
                }
            }
        }
        Self::from_values(ContainerKind::BlockBiomes, &values)
    }

    /// The palette.
    pub fn palette(&self) -> &Palette {
        &self.palette
    }

    /// The packed storage (indices into the palette, or global ids).
    pub fn storage(&self) -> &BitStorage {
        &self.storage
    }

    /// The global id that storage value `raw` names.
    #[inline]
    fn value_of_raw(&self, raw: u32) -> u32 {
        match &self.palette {
            Palette::Single(value) => *value,
            Palette::Indirect(ids) => ids.get(raw as usize).copied().unwrap_or_default(),
            Palette::Global => raw,
        }
    }

    /// The global id at `index` (see [`ContainerKind::index`]).
    #[inline]
    pub fn get(&self, index: usize) -> u32 {
        match &self.palette {
            Palette::Single(value) => *value,
            Palette::Indirect(_) | Palette::Global => self.value_of_raw(self.storage.get(index)),
        }
    }

    /// Sets the global id at `index`, growing the palette as needed. Returns the old value.
    pub fn set(&mut self, index: usize, value: u32) -> u32 {
        // One locate for the read and the (usual) write: the palette only changes the
        // storage's layout when it grows, which is handled separately.
        let slot = self.storage.slot(index);
        let old = match &self.palette {
            Palette::Single(single) => *single,
            Palette::Indirect(ids) => ids
                .get(self.storage.get_at(slot) as usize)
                .copied()
                .unwrap_or_default(),
            Palette::Global => self.storage.get_at(slot),
        };
        if old == value {
            return old;
        }
        // What the write does to the palette: the storage value to write, or nothing when the
        // palette is full (or single-valued) and must grow first.
        let write = match &mut self.palette {
            Palette::Global => Some(value),
            Palette::Indirect(ids) => {
                // Writes come in runs of one state: the remembered index saves the scan.
                // The entry is checked against the palette so a stale hint can only cost
                // a scan, never a wrong index.
                if self.last_set.0 == value && ids.get(self.last_set.1 as usize) == Some(&value) {
                    Some(self.last_set.1)
                } else if let Some(i) = ids.iter().position(|&id| id == value) {
                    let id = u32::try_from(i).unwrap_or_default();
                    self.last_set = (value, id);
                    Some(id)
                } else {
                    let capacity = 1usize << self.storage.bits();
                    if ids.len() < capacity {
                        ids.push(value);
                        let id = u32::try_from(ids.len() - 1).unwrap_or_default();
                        self.last_set = (value, id);
                        Some(id)
                    } else {
                        None
                    }
                }
            }
            Palette::Single(_) => None,
        };
        if let Some(palette_index) = write {
            self.storage.set_at(slot, palette_index);
        } else {
            // Grow one bit, like vanilla's `onResize(bits + 1)`. A full palette has
            // exactly `2^bits` entries.
            let id = self.grow((1usize << self.storage.bits()) + 1, value);
            self.storage.set(index, id);
        }
        old
    }

    /// Applies `writes` (`(index, global id)` pairs) in order, exactly like calling
    /// [`PalettedContainer::set`] on each, faster: the storage is unpacked once, the writes
    /// run on a flat buffer, and it is packed once at the end.
    ///
    /// `changed` hears every write that changed a value, with its index, old and new id.
    pub(crate) fn set_many(
        &mut self,
        writes: impl Iterator<Item = (usize, u32)>,
        mut changed: impl FnMut(usize, u32, u32),
    ) {
        // The batch has its own last-value cache and can grow the palette: the container's
        // remembered lookup is stale afterwards.
        self.last_set = Self::NO_LAST_SET;
        let mut bits = self.storage.bits();
        let mut grew = false;
        let mut flat: Vec<u32> = Vec::new();
        self.storage.decode_into(&mut flat);
        // Writes come in runs of one state: remember the last palette answer so a run costs
        // one search, not one per block.
        let mut last: (u32, u32) = (u32::MAX, u32::MAX);
        for (index, value) in writes {
            let old = self.value_of_raw(flat[index]);
            if old == value {
                continue;
            }
            // The same palette step as `set`, on the flat storage.
            let write = match &mut self.palette {
                Palette::Global => Some(value),
                Palette::Indirect(ids) => {
                    if value == last.0 {
                        Some(last.1)
                    } else if let Some(i) = ids.iter().position(|&id| id == value) {
                        let id = u32::try_from(i).unwrap_or_default();
                        last = (value, id);
                        Some(id)
                    } else {
                        let capacity = 1usize << bits;
                        if ids.len() < capacity {
                            ids.push(value);
                            let id = u32::try_from(ids.len() - 1).unwrap_or_default();
                            last = (value, id);
                            Some(id)
                        } else {
                            None
                        }
                    }
                }
                Palette::Single(_) => None,
            };
            let id = if let Some(id) = write {
                id
            } else if bits == 0 {
                // A single-valued palette's one growth: every flat entry is still the
                // single value's index 0, so the palette becomes [single, value] and no
                // entry has to be re-encoded. (The batch knows its values: this is the
                // terrain fill's section, whose storage is sized once here.)
                let single = match &self.palette {
                    Palette::Single(single) => *single,
                    Palette::Indirect(_) | Palette::Global => {
                        unreachable!("a zero-width storage has a single-valued palette")
                    }
                };
                let (palette_type, new_bits) = self.kind.configuration(2);
                debug_assert!(matches!(
                    palette_type,
                    PaletteType::Linear | PaletteType::HashMap
                ));
                bits = new_bits;
                grew = true;
                last = (u32::MAX, u32::MAX);
                self.palette = Palette::Indirect(vec![single, value]);
                1
            } else {
                grew = true;
                last = (u32::MAX, u32::MAX);
                self.grow_flat(&mut flat, &mut bits, value)
            };
            flat[index] = id;
            changed(index, old, value);
        }
        self.storage.repack_reusing(bits, &flat, !grew);
    }

    /// [`PalettedContainer::grow`] on the flat storage: reconfigures the palette for one more
    /// entry, re-encodes `flat` in place and updates `bits`.
    fn grow_flat(&mut self, flat: &mut [u32], bits: &mut u32, added: u32) -> u32 {
        self.last_set = Self::NO_LAST_SET;
        let old_bits = *bits;
        let (palette_type, new_bits) = self.kind.configuration((1usize << old_bits) + 1);
        *bits = new_bits;
        match palette_type {
            // Growth always needs at least two entries; kept total for safety. A single
            // palette has a zero-width storage, so `flat` is all zeros.
            PaletteType::Single => {
                self.palette = Palette::Single(added);
                0
            }
            PaletteType::Linear | PaletteType::HashMap => {
                let mut values: Vec<u32> = Vec::new();
                // Old storage value -> position in `values` (duplicates share one).
                let mut mapping = vec![u32::MAX; 1usize << old_bits];
                for raw in flat.iter_mut() {
                    let slot = &mut mapping[*raw as usize];
                    if *slot == u32::MAX {
                        let value = self.value_of_raw(*raw);
                        let id = values.iter().position(|&v| v == value).unwrap_or_else(|| {
                            values.push(value);
                            values.len() - 1
                        });
                        *slot = u32::try_from(id).unwrap_or_default();
                    }
                    *raw = *slot;
                }
                values.push(added);
                let id = u32::try_from(values.len() - 1).unwrap_or_default();
                self.palette = Palette::Indirect(values);
                id
            }
            PaletteType::Global => {
                for raw in flat.iter_mut() {
                    *raw = self.value_of_raw(*raw);
                }
                self.palette = Palette::Global;
                added
            }
        }
    }

    /// Rebuilds the container in the configuration for `palette_size` entries and adds
    /// `added`, which is not in the palette; returns the storage value for `added`.
    ///
    /// Vanilla's `onResize` starts an empty palette and `Data.copyFrom` walks the old storage
    /// in index order, giving each value a new id on first occurrence; `added` comes last.
    /// Unused entries are dropped and duplicates merged, so a palette loaded in disk order
    /// (R14) grows into the same palette vanilla and Paper build, and the wire (R41) and saved
    /// (R22) forms match theirs.
    fn grow(&mut self, palette_size: usize, added: u32) -> u32 {
        let (kind, bits) = self.kind.configuration(palette_size);
        let size = self.kind.size();
        let mut storage = BitStorage::new(bits, size);
        let (palette, id) = match kind {
            // Growth always needs at least two entries; kept total for safety.
            PaletteType::Single => (Palette::Single(added), 0),
            PaletteType::Linear | PaletteType::HashMap => {
                let (mut values, reencoded) = self.values_by_first_occurrence();
                for (i, new_id) in reencoded.into_iter().enumerate() {
                    storage.set(i, new_id);
                }
                values.push(added);
                let id = u32::try_from(values.len() - 1).unwrap_or_default();
                (Palette::Indirect(values), id)
            }
            PaletteType::Global => {
                for i in 0..size {
                    storage.set(i, self.get(i));
                }
                (Palette::Global, added)
            }
        };
        self.palette = palette;
        self.storage = storage;
        self.last_set = Self::NO_LAST_SET;
        id
    }

    /// The distinct values in storage-index order of first occurrence, and every entry
    /// re-encoded as its position in that list (vanilla `Data.copyFrom`: ids are given by
    /// value, so two palette entries holding the same value share one id).
    fn values_by_first_occurrence(&self) -> (Vec<u32>, Vec<u32>) {
        let (used, reencoded) = first_occurrence(&self.storage);
        let raw_value = |raw: u32| match &self.palette {
            Palette::Single(value) => *value,
            Palette::Indirect(ids) => ids.get(raw as usize).copied().unwrap_or_default(),
            Palette::Global => raw,
        };
        let mut values: Vec<u32> = Vec::with_capacity(used.len() + 1);
        // Position in `used` -> position in `values` (differs only for duplicate values).
        let merged: Vec<u32> = used
            .into_iter()
            .map(|raw| {
                let value = raw_value(raw);
                let id = values.iter().position(|&v| v == value).unwrap_or_else(|| {
                    values.push(value);
                    values.len() - 1
                });
                u32::try_from(id).unwrap_or_default()
            })
            .collect();
        let reencoded = reencoded
            .into_iter()
            .map(|id| merged.get(id as usize).copied().unwrap_or_default())
            .collect();
        (values, reencoded)
    }

    /// Counts entries whose global id matches `predicate` (e.g. non-air blocks).
    ///
    /// The predicate runs once per palette entry (once per distinct value for a global
    /// palette), and a histogram over the storage does the counting, like Moonrise's block
    /// counting: section recounts stay cheap even with expensive predicates.
    pub fn count_matching(&self, mut predicate: impl FnMut(u32) -> bool) -> usize {
        match &self.palette {
            Palette::Single(value) => {
                if predicate(*value) {
                    self.kind.size()
                } else {
                    0
                }
            }
            Palette::Indirect(ids) => {
                let mut histogram = vec![0usize; ids.len()];
                for index in self.storage.iter() {
                    if let Some(count) = histogram.get_mut(index as usize) {
                        *count += 1;
                    }
                }
                ids.iter()
                    .zip(histogram)
                    .filter(|&(&id, count)| count > 0 && predicate(id))
                    .map(|(_, count)| count)
                    .sum()
            }
            Palette::Global => {
                let mut values: Vec<u32> = self.storage.iter().collect();
                values.sort_unstable();
                values
                    .chunk_by(|a, b| a == b)
                    .filter(|run| predicate(run[0]))
                    .map(<[u32]>::len)
                    .sum()
            }
        }
    }
}

/// The distinct storage values in first-occurrence order, and every entry re-encoded as its
/// position in that list (Moonrise's `PaletteReadoutCache.readout`).
fn first_occurrence(storage: &BitStorage) -> (Vec<u32>, Vec<u32>) {
    fn next_id(raw: u32, used: &mut Vec<u32>) -> u32 {
        let id = u32::try_from(used.len()).unwrap_or(u32::MAX);
        used.push(raw);
        id
    }

    let mut used = Vec::new();
    let mut reencoded = Vec::with_capacity(storage.size());
    if storage.bits() <= 12 {
        // Indirect palettes have at most 8 bits: a dense table is cheaper than hashing.
        let mut mapping = vec![u32::MAX; 1usize << storage.bits()];
        for raw in storage.iter() {
            // `raw < 2^bits`, so it indexes the table.
            let slot = &mut mapping[raw as usize];
            if *slot == u32::MAX {
                *slot = next_id(raw, &mut used);
            }
            reencoded.push(*slot);
        }
    } else {
        let mut mapping: HashMap<u32, u32> = HashMap::new();
        for raw in storage.iter() {
            let id = if let Some(&id) = mapping.get(&raw) {
                id
            } else {
                let id = next_id(raw, &mut used);
                mapping.insert(raw, id);
                id
            };
            reencoded.push(id);
        }
    }
    (used, reencoded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_data::blocks;
    use proptest::prelude::*;

    fn state(name: &str) -> u32 {
        u32::from(blocks::default_state(name).unwrap())
    }

    /// Small deterministic generator for test data.
    struct XorShift(u32);

    impl XorShift {
        fn next(&mut self) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0
        }
    }

    /// Packs `indices` at `bits` and sets every padding bit, like a careless writer might.
    fn pack_with_padding(bits: u32, indices: &[u32]) -> Vec<u64> {
        let mut storage = BitStorage::new(bits, indices.len());
        for (i, &index) in indices.iter().enumerate() {
            storage.set(i, index);
        }
        let used_bits = (64 / bits) * bits;
        let padding = if used_bits == 64 {
            0
        } else {
            !((1u64 << used_bits) - 1)
        };
        storage
            .into_words()
            .into_iter()
            .map(|w| w | padding)
            .collect()
    }

    /// Every storage value of an indirect container is a palette index: the invariant a
    /// scan over the packed storage may rely on when it stops once every palette index was
    /// seen. A single-valued container has a zero-width storage; a global one has no
    /// palette list.
    fn assert_storage_within_palette(container: &PalettedContainer) {
        match container.palette() {
            Palette::Single(_) => assert_eq!(container.storage().bits(), 0),
            Palette::Indirect(ids) => {
                assert!(
                    container
                        .storage()
                        .iter()
                        .all(|raw| usize::try_from(raw).unwrap_or(usize::MAX) < ids.len())
                );
            }
            Palette::Global => {}
        }
    }

    /// Indices that use every palette entry at least once, then pseudo-random ones.
    fn indices_using_all(n: usize, size: usize, seed: u32) -> Vec<u32> {
        let mut rng = XorShift(seed);
        (0..size)
            .map(|i| {
                if i < n {
                    u32::try_from(n - 1 - i).unwrap()
                } else {
                    rng.next() % u32::try_from(n).unwrap()
                }
            })
            .collect()
    }

    #[test]
    fn single_value_container() {
        let c = PalettedContainer::filled(ContainerKind::BlockStates, 0);
        assert_eq!(c.palette(), &Palette::Single(0));
        assert_eq!(c.storage().bits(), 0);
        assert_eq!(c.storage().words().len(), 0);
        assert_eq!(c.get(1234), 0);
    }

    #[test]
    fn two_block_states_use_a_four_bit_linear_palette() {
        let mut c = PalettedContainer::filled(ContainerKind::BlockStates, 0);
        c.set(0, 79);
        assert_eq!(c.palette(), &Palette::Indirect(vec![0, 79]));
        assert_eq!(c.storage().bits(), 4);
        assert_eq!(c.storage().words().len(), 256);
        assert_eq!(c.get(0), 79);
        assert_eq!(c.get(1), 0);
    }

    #[test]
    fn grows_to_hashmap_then_global() {
        let mut c = PalettedContainer::filled(ContainerKind::BlockStates, 0);
        for i in 1..=16u32 {
            c.set(i as usize, i);
        }
        // 17 distinct values → 5 bits, hash-map palette.
        assert_eq!(c.storage().bits(), 5);
        for i in 17..=300u32 {
            c.set(i as usize, i);
        }
        // > 256 distinct values → global palette with ceil_log2(state count) bits.
        assert_eq!(c.palette(), &Palette::Global);
        assert_eq!(
            c.storage().bits(),
            crate::ceil_log2(plank_data::blocks::STATE_COUNT)
        );
        for i in 0..=300u32 {
            assert_eq!(c.get(i as usize), i);
        }
    }

    #[test]
    fn growing_a_loaded_palette_renumbers_by_first_occurrence() {
        // A full 16-entry disk palette whose order is not first-occurrence order: entry 0 is
        // unused and entry 7 repeats entry 3's value.
        let mut palette: Vec<u32> = (100..116).collect();
        palette[7] = 103;
        let mut rng = XorShift(0xC0FF_EE11);
        let indices: Vec<u32> = (0..4096u32)
            .map(|i| if i < 15 { 15 - i } else { 1 + rng.next() % 15 })
            .collect();
        let mut c = PalettedContainer::from_disk(
            ContainerKind::BlockStates,
            palette.clone(),
            Some(pack_with_padding(4, &indices)),
        )
        .unwrap();
        assert_eq!(c.palette(), &Palette::Indirect(palette.clone()));

        // A 17th value grows to a 5-bit hash-map palette (vanilla `onResize(5)`).
        let before: Vec<u32> = (0..4096).map(|i| c.get(i)).collect();
        assert_eq!(c.set(4095, 999), before[4095]);
        let expected = vec![
            115, 114, 113, 112, 111, 110, 109, 108, 103, 106, 105, 104, 102, 101, 999,
        ];
        assert_eq!(c.palette(), &Palette::Indirect(expected.clone()));
        assert_eq!(c.storage().bits(), 5);
        for (i, &value) in before.iter().enumerate().take(4095) {
            assert_eq!(c.get(i), value, "index {i}");
        }
        assert_eq!(c.get(4095), 999);
        // Every entry is used but 15 entries need only 4 bits on disk: repacked, same order.
        assert_eq!(c.to_disk().palette, expected);

        // Single-valued containers still grow to [old, new].
        let mut single = PalettedContainer::filled(ContainerKind::Biomes, 41);
        single.set(63, 7);
        assert_eq!(single.palette(), &Palette::Indirect(vec![41, 7]));
        assert_eq!(single.storage().bits(), 1);
    }

    #[test]
    fn growing_a_full_hash_map_palette_drops_unused_entries() {
        let mut c = PalettedContainer::filled(ContainerKind::BlockStates, 0);
        for i in 1..32u32 {
            c.set(i as usize, 1000 + i);
        }
        // 32 entries at 5 bits; overwrite entry 1's only use so 1001 becomes unused.
        assert_eq!(c.storage().bits(), 5);
        c.set(1, 0);
        c.set(4000, 2000);
        assert_eq!(c.storage().bits(), 6);
        let mut expected = vec![0];
        expected.extend(1002..1032);
        expected.push(2000);
        assert_eq!(c.palette(), &Palette::Indirect(expected));
    }

    #[test]
    fn biome_palette_uses_exact_bits() {
        let mut c = PalettedContainer::filled(ContainerKind::Biomes, 41);
        c.set(0, 1);
        c.set(1, 2);
        assert_eq!(c.storage().bits(), 2);
        assert_eq!(c.storage().words().len(), 2); // 64 entries, 32 per word
    }

    #[test]
    fn index_order() {
        assert_eq!(ContainerKind::BlockStates.index(1, 0, 0), 1);
        assert_eq!(ContainerKind::BlockStates.index(0, 0, 1), 16);
        assert_eq!(ContainerKind::BlockStates.index(0, 1, 0), 256);
        assert_eq!(ContainerKind::Biomes.index(0, 1, 0), 16);
        // 26.4 biomes have the block layout: 4 bits per axis.
        assert_eq!(ContainerKind::BlockBiomes.index(0, 1, 0), 256);
        assert_eq!(ContainerKind::BlockBiomes.index(15, 15, 15), 4095);
    }

    #[test]
    fn the_section_biome_container_follows_the_version() {
        use plank_data::GameVersion;
        assert_eq!(
            ContainerKind::section_biomes(GameVersion::V26_3),
            ContainerKind::Biomes
        );
        assert_eq!(
            ContainerKind::section_biomes(GameVersion::V26_4),
            ContainerKind::BlockBiomes
        );
        // Generation keeps the noise grid in both versions.
        assert_eq!(ContainerKind::noise_biomes(), ContainerKind::Biomes);
        assert_eq!(ContainerKind::Biomes.size(), 64);
        assert_eq!(ContainerKind::BlockBiomes.size(), 4096);
        assert!(ContainerKind::BlockBiomes.is_biomes());
        assert!(!ContainerKind::BlockStates.is_biomes());
    }

    /// 26.4's `Strategy.createForBiomes`: 1–4 bits linear, 5–8 hash-map, past that the
    /// global palette; 26.3's keeps 1–3 linear and goes global at 4.
    #[test]
    fn block_biome_palette_follows_26_4() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let kind = ContainerKind::BlockBiomes;
        assert_eq!(kind.configuration(1), (PaletteType::Single, 0));
        for (n, bits) in [(2, 1), (3, 2), (5, 3), (9, 4)] {
            assert_eq!(kind.configuration(n), (PaletteType::Linear, bits), "{n}");
        }
        for (n, bits) in [(17, 5), (33, 6), (65, 7), (129, 8), (256, 8)] {
            assert_eq!(kind.configuration(n), (PaletteType::HashMap, bits), "{n}");
        }
        let registry = plank_data::registry::synced_registry("minecraft:worldgen/biome")
            .map_or(1, plank_data::Registry::len);
        let global = crate::ceil_log2(u32::try_from(registry).unwrap());
        assert_eq!(kind.configuration(257), (PaletteType::Global, global));
        // 26.3 is untouched: 8 values still fit 3 bits, 9 go to the global palette.
        assert_eq!(
            ContainerKind::Biomes.configuration(8),
            (PaletteType::Linear, 3)
        );
        assert_eq!(
            ContainerKind::Biomes.configuration(9).0,
            PaletteType::Global
        );

        // And a container really walks that path: 9 distinct biomes stay indirect at 4 bits.
        let mut c = PalettedContainer::filled(kind, 0);
        for value in 1..9u32 {
            c.set(value as usize, value);
        }
        assert_eq!(c.storage().bits(), 4);
        assert!(matches!(c.palette(), Palette::Indirect(_)));
        assert_eq!(c.storage().words().len(), BitStorage::word_count(4, 4096));
        // Grow to as many distinct values as the registry really has (the global palette's
        // width is the registry's, so an id past it would not fit).
        let n = registry.min(129);
        let n = u32::try_from(n).unwrap();
        for value in 9..n {
            c.set(value as usize, value);
        }
        let (palette_type, bits) = kind.configuration(usize::try_from(n).unwrap());
        assert_eq!(c.storage().bits(), bits);
        assert_eq!(
            matches!(c.palette(), Palette::Global),
            palette_type == PaletteType::Global
        );
    }

    #[test]
    fn block_biome_disk_round_trip() {
        // Two biomes: one bit, 64 entries per long, 64 longs.
        let palette = vec![41, 7];
        let indices: Vec<u32> = (0..4096).map(|i| u32::from(i % 3 == 0)).collect();
        let words = pack_with_padding(1, &indices);
        assert_eq!(words.len(), 64);
        let c = PalettedContainer::from_disk(
            ContainerKind::BlockBiomes,
            palette.clone(),
            Some(words.clone()),
        )
        .unwrap();
        assert_eq!(c.storage().bits(), 1);
        for (i, &index) in indices.iter().enumerate() {
            assert_eq!(c.get(i), palette[index as usize]);
        }
        assert_eq!(
            c.to_disk(),
            DiskContainer {
                palette,
                data: Some(words)
            }
        );
    }

    /// The container built by setting every cell in order, the way sections were written
    /// before values were packed directly.
    fn by_setting_cells(kind: ContainerKind, values: &[u32]) -> PalettedContainer {
        let mut container = PalettedContainer::filled(kind, values[0]);
        for (index, &value) in values.iter().enumerate() {
            container.set(index, value);
        }
        container
    }

    /// Building a container from its values directly gives the same palette (in
    /// first-occurrence order), the same packed storage and the same disk form as setting
    /// every cell in index order, for every palette shape: single, indirect at each width
    /// and global, on both container sizes.
    #[test]
    fn from_values_matches_setting_every_cell() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let patterns = |size: usize, distinct: u32| -> Vec<u32> {
            // Spread the distinct values over the section, in varying orders.
            (0..size)
                .map(|i| {
                    let i = u32::try_from(i).unwrap();
                    (i.wrapping_mul(31) + i / 7) % distinct
                })
                .collect()
        };
        for (kind, distincts) in [
            (ContainerKind::Biomes, [1u32, 2, 3, 5, 8, 9, 40].as_slice()),
            (
                ContainerKind::BlockBiomes,
                [1u32, 2, 3, 5, 9, 17, 33, 64].as_slice(),
            ),
            (
                ContainerKind::BlockStates,
                [1u32, 2, 5, 17, 65, 257, 300].as_slice(),
            ),
        ] {
            for &distinct in distincts {
                let values = patterns(kind.size(), distinct);
                let direct = PalettedContainer::from_values(kind, &values);
                let by_cells = by_setting_cells(kind, &values);
                assert_eq!(direct.palette(), by_cells.palette(), "{kind:?} x{distinct}");
                assert_eq!(
                    direct.storage().bits(),
                    by_cells.storage().bits(),
                    "{kind:?} x{distinct}"
                );
                assert_eq!(
                    direct.storage().words(),
                    by_cells.storage().words(),
                    "{kind:?} x{distinct}"
                );
                assert_eq!(direct.to_disk(), by_cells.to_disk(), "{kind:?} x{distinct}");
                assert_eq!(direct, by_cells, "{kind:?} x{distinct}");
            }
        }
        // Constant and already-ordered extremes.
        for kind in [ContainerKind::Biomes, ContainerKind::BlockBiomes] {
            let constant = vec![7u32; kind.size()];
            assert_eq!(
                PalettedContainer::from_values(kind, &constant),
                by_setting_cells(kind, &constant),
                "{kind:?} constant"
            );
            let ordered: Vec<u32> = (0..kind.size())
                .map(|i| u32::try_from(i % 251).unwrap())
                .collect();
            assert_eq!(
                PalettedContainer::from_values(kind, &ordered),
                by_setting_cells(kind, &ordered),
                "{kind:?} ordered"
            );
        }
    }

    /// The randomized counterpart of [`from_values_matches_setting_every_cell`], with fixed
    /// seeds: every palette shape a section can reach (single, each indirect width, hash-map
    /// and global) on the noise-biome grid, the 26.4 block-biome grid and block states, at
    /// full length and on a prefix (the padding cells). The palette list in first-occurrence
    /// order, the bits, the packed words and the disk form must all equal the cell-by-cell
    /// container's.
    #[test]
    fn from_values_matches_setting_every_cell_on_random_sections() {
        plank_mojang::testing::install_registries().expect("official server jar");
        // The single value, every indirect width 2..=16, then the shapes past 16.
        let counts = [
            1usize, 2, 3, 4, 5, 6, 7, 8, 9, 12, 15, 16, 17, 24, 32, 33, 48, 64, 65, 100, 128, 129,
            200, 256, 257, 300,
        ];
        for (kind_seed, kind) in [
            (0x5EED_0001u32, ContainerKind::Biomes),
            (0x5EED_0002, ContainerKind::BlockBiomes),
            (0x5EED_0003, ContainerKind::BlockStates),
        ] {
            let global_size = usize::try_from(kind.global_size()).unwrap();
            for (case, &distinct) in counts.iter().enumerate() {
                // Every id occurs at least once, so the palette really has that size.
                if distinct > kind.size() {
                    continue;
                }
                let (palette_type, _) = kind.configuration(distinct);
                let global = palette_type == PaletteType::Global;
                // The global storage holds the ids themselves, so they must fit its width.
                if global && distinct > global_size {
                    continue;
                }
                let mut rng =
                    XorShift(kind_seed ^ (u32::try_from(case).unwrap()).wrapping_mul(0x9E37_79B9));
                let mut ids: Vec<u32> = Vec::new();
                while ids.len() < distinct {
                    let id = if global {
                        rng.next() % u32::try_from(global_size).unwrap()
                    } else {
                        // An indirect palette only stores positions, so any id is valid.
                        rng.next()
                    };
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
                for i in (1..distinct).rev() {
                    let j = rng.next() as usize % (i + 1);
                    ids.swap(i, j);
                }
                let mut values: Vec<u32> = ids.clone();
                while values.len() < kind.size() {
                    values.push(ids[rng.next() as usize % distinct]);
                }
                // The full section, and a prefix past the first occurrence of every id (the
                // container pads the rest with the first value).
                let prefix = distinct + rng.next() as usize % (kind.size() - distinct + 1);
                for len in [kind.size(), prefix] {
                    let values = &values[..len];
                    let direct = PalettedContainer::from_values(kind, values);
                    let by_cells = by_setting_cells(kind, values);
                    let what = format!("{kind:?} x{distinct} len {len}");
                    assert_eq!(direct.palette(), by_cells.palette(), "palette {what}");
                    assert_eq!(
                        direct.storage().bits(),
                        by_cells.storage().bits(),
                        "bits {what}"
                    );
                    assert_eq!(
                        direct.storage().words(),
                        by_cells.storage().words(),
                        "words {what}"
                    );
                    assert_eq!(direct.to_disk(), by_cells.to_disk(), "disk {what}");
                    assert_eq!(direct, by_cells, "container {what}");
                }
            }
        }
    }

    /// No constructor leaves a storage value at or past the palette length: `filled` is
    /// single-valued, `set` and `set_many` only write palette positions (growing the
    /// palette first), `from_values` writes positions in its own first-occurrence palette,
    /// `from_disk` rejects an out-of-range index outright, and the noise-to-block expansion
    /// goes through `from_values` or clones a block container unchanged.
    #[test]
    fn no_constructor_leaves_storage_past_the_palette() {
        plank_mojang::testing::install_registries().expect("official server jar");
        for kind in [
            ContainerKind::Biomes,
            ContainerKind::BlockBiomes,
            ContainerKind::BlockStates,
        ] {
            assert_storage_within_palette(&PalettedContainer::filled(kind, 7));
        }
        // `set`, growing through every width, then overwriting cells so entries go unused.
        for (kind, distinct) in [
            (ContainerKind::Biomes, 40u32),
            (ContainerKind::BlockBiomes, 70),
            (ContainerKind::BlockStates, 300),
        ] {
            let mut container = PalettedContainer::filled(kind, 5);
            for value in 0..distinct {
                let at = usize::try_from(value).unwrap();
                container.set(at, value);
                assert_storage_within_palette(&container);
            }
            for value in 0..distinct {
                let at = usize::try_from(value).unwrap();
                container.set(at, 5);
                assert_storage_within_palette(&container);
            }
        }
        // `set_many`, the batched write path, growing the palette one width at a time.
        let mut batched = PalettedContainer::filled(ContainerKind::BlockBiomes, 5);
        batched.set_many(
            (0..70usize).map(|at| (at, u32::try_from(at).unwrap())),
            |_, _, _| {},
        );
        assert_storage_within_palette(&batched);
        // `from_values`, at every palette shape on both biome grids and block states.
        for (kind, distincts) in [
            (ContainerKind::Biomes, [1u32, 2, 8, 9, 40].as_slice()),
            (ContainerKind::BlockBiomes, [1, 2, 9, 17, 70].as_slice()),
            (ContainerKind::BlockStates, [1, 2, 17, 65, 300].as_slice()),
        ] {
            for &distinct in distincts {
                let values: Vec<u32> = (0..kind.size())
                    .map(|i| {
                        let i = u32::try_from(i).unwrap();
                        (i.wrapping_mul(31) + i / 7) % distinct
                    })
                    .collect();
                assert_storage_within_palette(&PalettedContainer::from_values(kind, &values));
            }
        }
        // `from_disk`: a kept indirect palette (padding bits set) and a repacked global one.
        for kind in [ContainerKind::Biomes, ContainerKind::BlockBiomes] {
            let indices: Vec<u32> = (0..kind.size())
                .map(|i| u32::try_from(i % 2).unwrap())
                .collect();
            let words = pack_with_padding(kind.disk_bits(3), &indices);
            let kept = PalettedContainer::from_disk(kind, vec![33, 11, 22], Some(words)).unwrap();
            assert_storage_within_palette(&kept);
        }
        let palette: Vec<u32> = (0..257).map(|i| i % 64).collect();
        let indices = indices_using_all(257, ContainerKind::BlockStates.size(), 99);
        let words = pack_with_padding(ContainerKind::BlockStates.disk_bits(257), &indices);
        let repacked =
            PalettedContainer::from_disk(ContainerKind::BlockStates, palette, Some(words)).unwrap();
        assert_storage_within_palette(&repacked);
        // An index past the palette is refused, on both biome grids; a single entry
        // ignores its data entirely and stays single-valued.
        for kind in [ContainerKind::Biomes, ContainerKind::BlockBiomes] {
            let mut stray: Vec<u32> = (0..kind.size())
                .map(|i| u32::try_from(i % 2).unwrap())
                .collect();
            stray[10] = 3;
            let words = pack_with_padding(kind.disk_bits(3), &stray);
            assert_eq!(
                PalettedContainer::from_disk(kind, vec![11, 22, 33], Some(words)),
                Err(PaletteError::IndexOutOfRange {
                    index: 3,
                    palette_len: 3
                })
            );
        }
        let single =
            PalettedContainer::from_disk(ContainerKind::Biomes, vec![41], Some(vec![u64::MAX]))
                .unwrap();
        assert_storage_within_palette(&single);
        // The 26.3-to-26.4 expansion: from the noise grid (indirect and global alike) and
        // a block container cloned unchanged.
        let mut noise = PalettedContainer::filled(ContainerKind::Biomes, 41);
        noise.set(0, 7);
        noise.set(1, 9);
        let expanded = noise.to_block_biomes();
        assert_eq!(expanded.kind(), ContainerKind::BlockBiomes);
        assert_storage_within_palette(&expanded);
        let noise_values: Vec<u32> = (0..ContainerKind::Biomes.size())
            .map(|i| u32::try_from(i % 40).unwrap())
            .collect();
        let expanded =
            PalettedContainer::from_values(ContainerKind::Biomes, &noise_values).to_block_biomes();
        assert_storage_within_palette(&expanded);
        let block_values: Vec<u32> = (0..ContainerKind::BlockBiomes.size())
            .map(|i| u32::try_from(i % 70).unwrap())
            .collect();
        let block = PalettedContainer::from_values(ContainerKind::BlockBiomes, &block_values);
        assert_eq!(block.to_block_biomes(), block);
        assert_storage_within_palette(&block.to_block_biomes());
    }

    #[test]
    fn disk_bits_follow_vanilla_storage_widths() {
        let blocks = ContainerKind::BlockStates;
        let biomes = ContainerKind::Biomes;
        let block_bits: Vec<u32> = [0, 1, 2, 3, 16, 17, 32, 33, 64, 65, 128, 129, 256, 257, 4096]
            .iter()
            .map(|&n| blocks.disk_bits(n))
            .collect();
        assert_eq!(block_bits, [0, 0, 4, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 12]);
        let biome_bits: Vec<u32> = [0, 1, 2, 3, 4, 5, 8, 9, 64]
            .iter()
            .map(|&n| biomes.disk_bits(n))
            .collect();
        assert_eq!(biome_bits, [0, 0, 1, 2, 2, 3, 3, 4, 6]);
        // Word counts for each width (acceptance: 256/342/410/456/512 and 1/2/4).
        let block_words: Vec<usize> = [2, 17, 33, 65, 129]
            .iter()
            .map(|&n| BitStorage::word_count(blocks.disk_bits(n), blocks.size()))
            .collect();
        assert_eq!(block_words, [256, 342, 410, 456, 512]);
        let biome_words: Vec<usize> = [2, 3, 5]
            .iter()
            .map(|&n| BitStorage::word_count(biomes.disk_bits(n), biomes.size()))
            .collect();
        assert_eq!(biome_words, [1, 2, 4]);
    }

    #[test]
    fn from_disk_keeps_palette_order_and_longs() {
        let cases = [
            (ContainerKind::BlockStates, 2),
            (ContainerKind::BlockStates, 5),
            (ContainerKind::BlockStates, 16),
            (ContainerKind::BlockStates, 17),
            (ContainerKind::BlockStates, 256),
            (ContainerKind::Biomes, 2),
            (ContainerKind::Biomes, 8),
        ];
        for (kind, n) in cases {
            // Reverse order with a duplicate and (for n > 2) an unused trailing entry, so
            // neither sorting nor deduplication could go unnoticed.
            let mut palette: Vec<u32> = (0..u32::try_from(n).unwrap()).rev().collect();
            palette[0] = palette[n - 1];
            let bits = kind.disk_bits(n);
            let used = if n > 2 { n - 1 } else { n };
            let indices = indices_using_all(used, kind.size(), 0x1234_5678);
            let words = pack_with_padding(bits, &indices);
            let container =
                PalettedContainer::from_disk(kind, palette.clone(), Some(words.clone())).unwrap();
            assert_eq!(container.palette(), &Palette::Indirect(palette.clone()));
            assert_eq!(container.storage().bits(), bits, "{kind:?} n={n}");
            assert_eq!(
                container.storage().words(),
                words.as_slice(),
                "{kind:?} n={n}"
            );
            for (i, &index) in indices.iter().enumerate() {
                assert_eq!(container.get(i), palette[index as usize]);
            }
        }
    }

    #[test]
    fn from_disk_ignores_data_for_a_single_entry() {
        let c = PalettedContainer::from_disk(ContainerKind::Biomes, vec![41], Some(vec![7; 3]))
            .unwrap();
        assert_eq!(c, PalettedContainer::filled(ContainerKind::Biomes, 41));
        let c = PalettedContainer::from_disk(ContainerKind::BlockStates, vec![9], None).unwrap();
        assert_eq!(c.palette(), &Palette::Single(9));
    }

    #[test]
    fn larger_palettes_repack_to_global_ids() {
        plank_mojang::testing::install_registries().expect("official server jar");
        for (kind, n) in [
            (ContainerKind::BlockStates, 257),
            (ContainerKind::Biomes, 9),
        ] {
            let palette: Vec<u32> = (0..u32::try_from(n).unwrap()).map(|i| i * 3 % 50).collect();
            let indices = indices_using_all(n.min(kind.size()), kind.size(), 99);
            let words = pack_with_padding(kind.disk_bits(n), &indices);
            let container =
                PalettedContainer::from_disk(kind, palette.clone(), Some(words)).unwrap();
            assert_eq!(container.palette(), &Palette::Global);
            assert_eq!(
                container.storage().bits(),
                crate::ceil_log2(kind.global_size())
            );
            for (i, &index) in indices.iter().enumerate() {
                assert_eq!(container.get(i), palette[index as usize]);
            }
        }
    }

    #[test]
    fn from_disk_reports_every_error() {
        let blocks = ContainerKind::BlockStates;
        assert_eq!(
            PalettedContainer::from_disk(blocks, Vec::new(), Some(vec![0; 256])),
            Err(PaletteError::EmptyPalette)
        );
        assert_eq!(
            PalettedContainer::from_disk(blocks, vec![0, 1], None),
            Err(PaletteError::MissingData { palette_len: 2 })
        );
        assert_eq!(
            PalettedContainer::from_disk(blocks, vec![0, 1], Some(vec![0; 255])),
            Err(PaletteError::WrongDataLength {
                expected: 256,
                actual: 255
            })
        );
        // Nine biome entries: 4 bits, 16 per long, 4 longs.
        assert_eq!(
            PalettedContainer::from_disk(ContainerKind::Biomes, vec![0; 9], Some(vec![0; 5])),
            Err(PaletteError::WrongDataLength {
                expected: 4,
                actual: 5
            })
        );
        // Index 3 in a 3-entry palette (4 bits leave room for it).
        let mut words = vec![0u64; 256];
        words[10] = 3 << 8;
        assert_eq!(
            PalettedContainer::from_disk(blocks, vec![0, 1, 2], Some(words)),
            Err(PaletteError::IndexOutOfRange {
                index: 3,
                palette_len: 3
            })
        );
        // The same rule on the repacking path.
        let mut words = vec![0u64; 4];
        words[0] = 9;
        assert_eq!(
            PalettedContainer::from_disk(ContainerKind::Biomes, vec![0; 9], Some(words)),
            Err(PaletteError::IndexOutOfRange {
                index: 9,
                palette_len: 9
            })
        );
        assert_eq!(
            PaletteError::MissingData { palette_len: 2 }.to_string(),
            "a palette of 2 entries has no data"
        );
    }

    #[test]
    fn moonrise_palette_round_trips_unchanged() {
        // Paper's flat section Y=-4: [air, bedrock, dirt, grass_block], every entry used.
        let palette = vec![
            0,
            state("minecraft:bedrock"),
            state("minecraft:dirt"),
            state("minecraft:grass_block"),
        ];
        let mut indices = vec![0u32; 4096];
        for (i, index) in indices.iter_mut().enumerate() {
            *index = match i / 256 {
                0 => 1,
                1 | 2 => 2,
                3 => 3,
                _ => 0,
            };
        }
        let words = pack_with_padding(4, &indices);
        let container = PalettedContainer::from_disk(
            ContainerKind::BlockStates,
            palette.clone(),
            Some(words.clone()),
        )
        .unwrap();
        assert_eq!(
            container.to_disk(),
            DiskContainer {
                palette,
                data: Some(words)
            }
        );
    }

    #[test]
    fn an_unused_entry_falls_back_to_first_occurrence_order() {
        // Air is listed first but never used: U = 3 differs from the palette length.
        let bedrock = state("minecraft:bedrock");
        let dirt = state("minecraft:dirt");
        let grass = state("minecraft:grass_block");
        let palette = vec![0, grass, dirt, bedrock];
        let indices: Vec<u32> = (0..4096)
            .map(|i| match i / 1024 {
                0 => 3, // bedrock first
                1 | 2 => 2,
                _ => 1,
            })
            .collect();
        let container = PalettedContainer::from_disk(
            ContainerKind::BlockStates,
            palette,
            Some(pack_with_padding(4, &indices)),
        )
        .unwrap();
        let disk = container.to_disk();
        assert_eq!(disk.palette, vec![bedrock, dirt, grass]);
        // Three entries still use the 4-bit minimum for blocks.
        let expected: Vec<u32> = indices.iter().map(|&i| 3 - i).collect();
        assert_eq!(disk.data, Some(pack_with_padding(4, &expected)));

        // A 17-entry hash-map palette with one unused entry drops to 4 bits.
        let palette: Vec<u32> = (100..117).collect();
        let indices = indices_using_all(16, 4096, 7);
        let container = PalettedContainer::from_disk(
            ContainerKind::BlockStates,
            palette,
            Some(pack_with_padding(5, &indices)),
        )
        .unwrap();
        let disk = container.to_disk();
        assert_eq!(disk.palette.len(), 16);
        assert_eq!(disk.data.as_ref().map(Vec::len), Some(256));
        // First occurrence: `indices_using_all` starts with 15, 14, ... 0.
        assert_eq!(disk.palette, (100..116).rev().collect::<Vec<u32>>());
    }

    #[test]
    fn to_disk_writes_one_used_value_without_data() {
        let mut c = PalettedContainer::filled(ContainerKind::BlockStates, 0);
        c.set(0, 7);
        c.set(0, 0); // palette [0, 7] but only 0 is used
        assert_eq!(
            c.to_disk(),
            DiskContainer {
                palette: vec![0],
                data: None
            }
        );
        assert_eq!(
            PalettedContainer::filled(ContainerKind::Biomes, 41).to_disk(),
            DiskContainer {
                palette: vec![41],
                data: None
            }
        );
    }

    #[test]
    fn to_disk_keeps_duplicates_when_every_entry_is_used() {
        let palette = vec![1, 10, 1];
        let indices = indices_using_all(3, 4096, 3);
        let words = pack_with_padding(4, &indices);
        let c = PalettedContainer::from_disk(
            ContainerKind::BlockStates,
            palette.clone(),
            Some(words.clone()),
        )
        .unwrap();
        assert_eq!(
            c.to_disk(),
            DiskContainer {
                palette,
                data: Some(words)
            }
        );
    }

    #[test]
    fn global_containers_write_a_first_occurrence_palette() {
        let mut c = PalettedContainer::filled(ContainerKind::BlockStates, 0);
        for i in 0..300u32 {
            c.set(i as usize, 1000 - i);
        }
        assert_eq!(c.palette(), &Palette::Global);
        let disk = c.to_disk();
        // 301 values (300 set + air): ceil_log2(301) = 9 bits.
        assert_eq!(disk.palette.len(), 301);
        assert_eq!(&disk.palette[..3], &[1000, 999, 998]);
        assert_eq!(disk.palette[300], 0);
        assert_eq!(
            disk.data.as_ref().map(Vec::len),
            Some(BitStorage::word_count(9, 4096))
        );
        let back =
            PalettedContainer::from_disk(ContainerKind::BlockStates, disk.palette, disk.data)
                .unwrap();
        for i in 0..4096 {
            assert_eq!(back.get(i), c.get(i));
        }
    }

    fn arbitrary_container() -> impl Strategy<Value = PalettedContainer> {
        plank_mojang::testing::install_registries().expect("official server jar");
        let kind = prop_oneof![
            Just(ContainerKind::BlockStates),
            Just(ContainerKind::Biomes),
            Just(ContainerKind::BlockBiomes)
        ];
        (kind, 1usize..=300, any::<u32>(), any::<bool>()).prop_map(|(kind, n, seed, by_set)| {
            let limit = if kind.is_biomes() { 60 } else { 35_000 };
            let mut rng = XorShift(seed | 1);
            let palette: Vec<u32> = (0..n).map(|_| rng.next() % limit).collect();
            if by_set {
                let mut c = PalettedContainer::filled(kind, palette[0]);
                for i in 0..kind.size() {
                    c.set(i, palette[rng.next() as usize % n]);
                }
                c
            } else {
                let indices: Vec<u32> = (0..kind.size())
                    .map(|_| rng.next() % u32::try_from(n).unwrap())
                    .collect();
                let words = pack_with_padding(kind.disk_bits(n).max(1), &indices);
                let data = (n > 1).then_some(words);
                PalettedContainer::from_disk(kind, palette, data).unwrap()
            }
        })
    }

    proptest! {
        #[test]
        fn disk_round_trip(container in arbitrary_container()) {
            let disk = container.to_disk();
            let back = PalettedContainer::from_disk(container.kind(), disk.palette.clone(), disk.data.clone()).unwrap();
            for i in 0..container.kind().size() {
                prop_assert_eq!(back.get(i), container.get(i));
            }
            // Saving what was loaded is stable.
            prop_assert_eq!(back.to_disk(), disk);
        }

        #[test]
        fn count_matching_equals_the_naive_count(container in arbitrary_container(), modulus in 1u32..7) {
            let predicate = |v: u32| v.is_multiple_of(modulus);
            let naive = (0..container.kind().size()).filter(|&i| predicate(container.get(i))).count();
            prop_assert_eq!(container.count_matching(predicate), naive);
        }
    }

    #[test]
    fn count_matching_runs_the_predicate_once_per_entry() {
        let mut c = PalettedContainer::filled(ContainerKind::BlockStates, 0);
        c.set(0, 5);
        c.set(1, 6);
        let mut calls = 0;
        let count = c.count_matching(|v| {
            calls += 1;
            v != 0
        });
        assert_eq!((count, calls), (2, 3));
        let filled = PalettedContainer::filled(ContainerKind::Biomes, 3);
        assert_eq!(filled.count_matching(|v| v == 3), 64);
        assert_eq!(filled.count_matching(|v| v != 3), 0);
    }

    /// The body of [`PalettedContainer::set`] before the last-value cache, kept verbatim as
    /// the oracle the cached implementation is checked against.
    fn set_uncached(container: &mut PalettedContainer, index: usize, value: u32) -> u32 {
        let slot = container.storage.slot(index);
        let old = match &container.palette {
            Palette::Single(single) => *single,
            Palette::Indirect(ids) => ids
                .get(container.storage.get_at(slot) as usize)
                .copied()
                .unwrap_or_default(),
            Palette::Global => container.storage.get_at(slot),
        };
        if old == value {
            return old;
        }
        let write = match &mut container.palette {
            Palette::Global => Some(value),
            Palette::Indirect(ids) => {
                if let Some(i) = ids.iter().position(|&id| id == value) {
                    Some(u32::try_from(i).unwrap_or_default())
                } else {
                    let capacity = 1usize << container.storage.bits();
                    if ids.len() < capacity {
                        ids.push(value);
                        Some(u32::try_from(ids.len() - 1).unwrap_or_default())
                    } else {
                        None
                    }
                }
            }
            Palette::Single(_) => None,
        };
        if let Some(palette_index) = write {
            container.storage.set_at(slot, palette_index);
        } else {
            let id = container.grow((1usize << container.storage.bits()) + 1, value);
            container.storage.set(index, id);
        }
        old
    }

    /// Ids for the randomized write sequences: mostly runs of one id, repeats of earlier
    /// ones, and fresh ones, so palettes grow through every width and values recur.
    struct ValuePool {
        next_new: u32,
        limit: u32,
        seen: Vec<u32>,
        last: u32,
    }

    impl ValuePool {
        fn new(limit: u32) -> Self {
            Self {
                next_new: 1,
                limit,
                seen: Vec::new(),
                last: 0,
            }
        }

        fn next(&mut self, rng: &mut XorShift) -> u32 {
            let value = match rng.next() % 6 {
                // A run of the last id.
                0 | 1 | 2 if !self.seen.is_empty() => self.last,
                // An id used before.
                3 if !self.seen.is_empty() => self.seen[rng.next() as usize % self.seen.len()],
                // A fresh id, kept inside the global id space so a global storage can
                // hold it.
                _ => {
                    let value = self.next_new % self.limit;
                    self.next_new = self.next_new.wrapping_add(1);
                    value
                }
            };
            self.last = value;
            if !self.seen.contains(&value) {
                self.seen.push(value);
            }
            value
        }
    }

    /// A container in one of the shapes a section reaches: one value, packed from a value
    /// list, or loaded from disk with duplicates and unused entries in its palette.
    fn random_start(kind: ContainerKind, rng: &mut XorShift) -> PalettedContainer {
        let limit = u32::try_from(kind.global_size()).unwrap();
        match rng.next() % 3 {
            0 => PalettedContainer::filled(kind, rng.next() % limit),
            1 => {
                let values: Vec<u32> = (0..kind.size()).map(|_| rng.next() % limit).collect();
                PalettedContainer::from_values(kind, &values)
            }
            _ => {
                let n = 2 + rng.next() as usize % 32;
                let n_u32 = u32::try_from(n).unwrap();
                let palette: Vec<u32> = (0..n).map(|_| rng.next() % limit).collect();
                let mut storage = BitStorage::new(kind.disk_bits(n).max(1), kind.size());
                for i in 0..kind.size() {
                    storage.set(i, rng.next() % n_u32);
                }
                PalettedContainer::from_disk(kind, palette, Some(storage.into_words())).unwrap()
            }
        }
    }

    /// Randomized sequences of `set`, `set_many`, `get`, clone and disk reload on all three
    /// container kinds, from every starting palette shape: after every step the container
    /// must equal the pre-cache implementation's (same return values, palette, storage bits
    /// and words, and serialised form).
    #[test]
    fn cached_set_matches_the_uncached_implementation() {
        plank_mojang::testing::install_registries().expect("official server jar");
        for (case, kind) in [
            ContainerKind::Biomes,
            ContainerKind::BlockBiomes,
            ContainerKind::BlockStates,
        ]
        .into_iter()
        .enumerate()
        {
            let limit = u32::try_from(kind.global_size()).unwrap();
            for seed in 0..2u32 {
                let mut rng = XorShift(
                    0xC0DE_0000
                        ^ (u32::try_from(case).unwrap() << 8)
                        ^ seed.wrapping_mul(0x9E37_79B9),
                );
                let mut subject = random_start(kind, &mut rng);
                let mut oracle = subject.clone();
                let mut pool = ValuePool::new(limit);
                for step in 0..300 {
                    let what = format!("{kind:?} seed {seed} step {step}");
                    match rng.next() % 12 {
                        0..=5 => {
                            let index = rng.next() as usize % kind.size();
                            let value = pool.next(&mut rng);
                            let got = subject.set(index, value);
                            let want = set_uncached(&mut oracle, index, value);
                            assert_eq!(got, want, "set return {what}");
                        }
                        6..=8 => {
                            let len = 1 + rng.next() as usize % 64;
                            let writes: Vec<(usize, u32)> = (0..len)
                                .map(|_| (rng.next() as usize % kind.size(), pool.next(&mut rng)))
                                .collect();
                            let mut got_changes = Vec::new();
                            let mut want_changes = Vec::new();
                            subject.set_many(writes.iter().copied(), |i, old, new| {
                                got_changes.push((i, old, new));
                            });
                            oracle.set_many(writes.iter().copied(), |i, old, new| {
                                want_changes.push((i, old, new));
                            });
                            assert_eq!(got_changes, want_changes, "set_many changes {what}");
                        }
                        9 => {
                            let index = rng.next() as usize % kind.size();
                            assert_eq!(subject.get(index), oracle.get(index), "get {what}");
                        }
                        10 => {
                            // A clone keeps the cached lookup valid: it must still behave.
                            subject = subject.clone();
                            oracle = oracle.clone();
                        }
                        _ => {
                            // A disk round trip: the cache starts empty again.
                            let disk = subject.to_disk();
                            let reloaded =
                                PalettedContainer::from_disk(kind, disk.palette, disk.data)
                                    .expect("a saved container loads");
                            let disk = oracle.to_disk();
                            let want = PalettedContainer::from_disk(kind, disk.palette, disk.data)
                                .expect("a saved container loads");
                            assert_eq!(reloaded, want, "reload {what}");
                            subject = reloaded;
                            oracle = want;
                        }
                    }
                    assert_eq!(subject.palette(), oracle.palette(), "palette {what}");
                    assert_eq!(
                        subject.storage().bits(),
                        oracle.storage().bits(),
                        "bits {what}"
                    );
                    assert_eq!(
                        subject.storage().words(),
                        oracle.storage().words(),
                        "words {what}"
                    );
                    assert_eq!(subject.to_disk(), oracle.to_disk(), "disk {what}");
                }
            }
        }
    }

    /// Every palette change either clears the cached lookup or keeps it right, and the
    /// constructors start without one.
    #[test]
    fn every_palette_change_clears_the_last_value_cache() {
        let none = PalettedContainer::NO_LAST_SET;
        // A single-valued palette grows on its first write: nothing cached yet.
        let mut c = PalettedContainer::filled(ContainerKind::BlockStates, 0);
        assert_eq!(c.last_set, none);
        c.set(0, 7);
        assert_eq!(c.last_set, none);
        // A found value is remembered, and a run reuses it.
        c.set(1, 7);
        assert_eq!(c.last_set, (7, 1));
        c.set(2, 7);
        assert_eq!(c.last_set, (7, 1));
        // set_many repacks the storage: cleared.
        c.set_many([(3, 7)].into_iter(), |_, _, _| {});
        assert_eq!(c.last_set, none);
        // Filling the palette remembers each pushed id; the growth clears it.
        c.set(4, 7);
        assert_eq!(c.last_set, (7, 1));
        for value in 100..114u32 {
            c.set(value as usize, value);
        }
        assert_eq!(c.storage().bits(), 4);
        assert_eq!(c.last_set, (113, 15));
        c.set(500, 114);
        assert_eq!(c.storage().bits(), 5);
        assert_eq!(c.last_set, none);
        // On to the global palette: every growth clears it, and a global write never sets
        // it.
        let mut value = 1000u32;
        while !matches!(c.palette(), Palette::Global) {
            c.set(usize::try_from(value).unwrap(), value);
            value += 1;
        }
        assert_eq!(c.last_set, none);
        c.set(0, value);
        assert_eq!(c.last_set, none);
        // The constructors start without one.
        let values: Vec<u32> = (0..4096).map(|i| u32::try_from(i % 40).unwrap()).collect();
        assert_eq!(
            PalettedContainer::from_values(ContainerKind::BlockStates, &values).last_set,
            none
        );
        let disk = c.to_disk();
        assert_eq!(
            PalettedContainer::from_disk(ContainerKind::BlockStates, disk.palette, disk.data)
                .unwrap()
                .last_set,
            none
        );
        // A clone keeps a valid one (same palette and storage).
        let mut cached = PalettedContainer::filled(ContainerKind::Biomes, 41);
        cached.set(0, 7);
        cached.set(1, 7);
        let clone = cached.clone();
        assert_eq!(clone.last_set, cached.last_set);
    }
}
