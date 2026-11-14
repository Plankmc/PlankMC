//! Paletted containers with vanilla's palette strategies (`PalettedContainer` + `Strategy`).

use crate::{BitStorage, ceil_log2};

/// What a container stores; decides entry count and palette thresholds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerKind {
    /// 16×16×16 block states.
    BlockStates,
    /// 4×4×4 biomes.
    Biomes,
}

impl ContainerKind {
    /// Number of entries (4096 or 64).
    pub const fn size(self) -> usize {
        match self {
            Self::BlockStates => 4096,
            Self::Biomes => 64,
        }
    }

    /// Bits per axis of the index (4 or 2).
    pub const fn axis_bits(self) -> u32 {
        match self {
            Self::BlockStates => 4,
            Self::Biomes => 2,
        }
    }

    /// Size of the global id space: total block states or biome registry entries.
    fn global_size(self) -> u32 {
        match self {
            Self::BlockStates => plank_data::blocks::STATE_COUNT,
            Self::Biomes => {
                let biomes = plank_data::registry::synced_registry("minecraft:worldgen/biome")
                    .map_or(1, plank_data::Registry::len);
                u32::try_from(biomes).unwrap_or(u32::MAX)
            }
        }
    }

    /// The palette and storage width vanilla picks for `palette_size` distinct values.
    fn configuration(self, palette_size: usize) -> (PaletteType, u32) {
        let requested = ceil_log2(u32::try_from(palette_size).unwrap_or(u32::MAX));
        match (self, requested) {
            (_, 0) => (PaletteType::Single, 0),
            (Self::BlockStates, 1..=4) => (PaletteType::Linear, 4),
            (Self::BlockStates, 5..=8) => (PaletteType::HashMap, requested),
            (Self::Biomes, 1..=3) => (PaletteType::Linear, requested),
            _ => (PaletteType::Global, ceil_log2(self.global_size())),
        }
    }

    /// Index of `(x, y, z)` within the container: `(y << a | z) << a | x`.
    pub const fn index(self, x: usize, y: usize, z: usize) -> usize {
        let a = self.axis_bits();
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
    /// wire form is identical).
    Indirect(Vec<u32>),
    /// Storage holds global ids directly.
    Global,
}

/// A paletted container of global ids (block states or biomes).
///
/// Writes keep the representation vanilla would have: values are added to the palette in first
/// use order and the container grows to the next configuration when the palette is full.
/// (Vanilla never shrinks a container on its own; neither does this one.)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PalettedContainer {
    kind: ContainerKind,
    palette: Palette,
    storage: BitStorage,
}

impl PalettedContainer {
    /// A container where every entry is `value`.
    pub fn filled(kind: ContainerKind, value: u32) -> Self {
        Self {
            kind,
            palette: Palette::Single(value),
            storage: BitStorage::new(0, kind.size()),
        }
    }

    /// The container kind.
    pub fn kind(&self) -> ContainerKind {
        self.kind
    }

    /// The palette.
    pub fn palette(&self) -> &Palette {
        &self.palette
    }

    /// The packed storage (indices into the palette, or global ids).
    pub fn storage(&self) -> &BitStorage {
        &self.storage
    }

    /// The global id at `index` (see [`ContainerKind::index`]).
    pub fn get(&self, index: usize) -> u32 {
        match &self.palette {
            Palette::Single(value) => *value,
            Palette::Indirect(ids) => ids[self.storage.get(index) as usize],
            Palette::Global => self.storage.get(index),
        }
    }

    /// Sets the global id at `index`, growing the palette as needed. Returns the old value.
    pub fn set(&mut self, index: usize, value: u32) -> u32 {
        let old = self.get(index);
        if old == value {
            return old;
        }
        let palette_index = self.palette_index_or_grow(value);
        self.storage.set(index, palette_index);
        old
    }

    /// Returns the storage value for `value`, adding it to the palette and resizing if needed.
    fn palette_index_or_grow(&mut self, value: u32) -> u32 {
        match &mut self.palette {
            Palette::Global => return value,
            Palette::Indirect(ids) => {
                if let Some(i) = ids.iter().position(|&id| id == value) {
                    return u32::try_from(i).unwrap_or_default();
                }
                let capacity = 1usize << self.storage.bits();
                if ids.len() < capacity {
                    ids.push(value);
                    return u32::try_from(ids.len() - 1).unwrap_or_default();
                }
            }
            Palette::Single(_) => {}
        }
        // Palette full (or single-valued): grow to the configuration for one more value.
        let mut values: Vec<u32> = match &self.palette {
            Palette::Single(v) => vec![*v],
            Palette::Indirect(ids) => ids.clone(),
            Palette::Global => unreachable!("global palettes never grow"),
        };
        values.push(value);
        self.resize(values);
        match &self.palette {
            Palette::Global => value,
            Palette::Indirect(ids) => u32::try_from(ids.len() - 1).unwrap_or_default(),
            Palette::Single(_) => 0,
        }
    }

    /// Rebuilds the container for `palette_values` (existing values first, in order).
    fn resize(&mut self, palette_values: Vec<u32>) {
        let (kind, bits) = self.kind.configuration(palette_values.len());
        let size = self.kind.size();
        let old: Vec<u32> = (0..size).map(|i| self.get(i)).collect();
        let mut storage = BitStorage::new(bits, size);
        let palette = match kind {
            PaletteType::Single => Palette::Single(palette_values[0]),
            PaletteType::Linear | PaletteType::HashMap => {
                for (i, value) in old.iter().enumerate() {
                    let index = palette_values.iter().position(|v| v == value).unwrap_or(0);
                    storage.set(i, u32::try_from(index).unwrap_or_default());
                }
                Palette::Indirect(palette_values)
            }
            PaletteType::Global => {
                for (i, value) in old.iter().enumerate() {
                    storage.set(i, *value);
                }
                Palette::Global
            }
        };
        self.palette = palette;
        self.storage = storage;
    }

    /// Counts entries matching `predicate` (e.g. non-air blocks).
    pub fn count(&self, mut predicate: impl FnMut(u32) -> bool) -> usize {
        match &self.palette {
            Palette::Single(value) => {
                if predicate(*value) {
                    self.kind.size()
                } else {
                    0
                }
            }
            _ => (0..self.kind.size())
                .filter(|&i| predicate(self.get(i)))
                .count(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    }
}
