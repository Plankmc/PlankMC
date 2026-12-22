//! Heightmaps (vanilla `Heightmap`): per column, the first free height above the highest block
//! matching a kind's predicate, stored relative to the bottom of the world.
//!
//! Saved FULL chunks carry the four FINAL kinds and Paper trusts them forever, sending them to
//! clients as loaded (r5 §2). So Plank keeps loaded heightmaps verbatim, maintains them like
//! `LevelChunk.setBlockState` does, and primes (recomputes) them only when they are missing,
//! have the wrong length or cannot be maintained (R16, R26).

use std::sync::Arc;

use crate::block_flags::{FLUID, MOTION_NO_LEAVES_TAG, MOTION_TAG, NOT_AIR, PLAIN_AIR};
use crate::{BitStorage, Section, block_flags, ceil_log2};

/// Heightmap kinds. Discriminants are the `Heightmap.Types` ids, also used on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum HeightmapKind {
    /// World generation copy of [`HeightmapKind::WorldSurface`].
    WorldSurfaceWg = 0,
    /// Highest non-air block.
    WorldSurface = 1,
    /// World generation copy of [`HeightmapKind::OceanFloor`].
    OceanFloorWg = 2,
    /// Highest block in `minecraft:blocks_motion_in_heightmap`.
    OceanFloor = 3,
    /// Highest block in `minecraft:blocks_motion_in_heightmap` or holding a fluid.
    MotionBlocking = 4,
    /// Highest block in `minecraft:blocks_motion_in_heightmap_no_leaves` or holding a fluid.
    MotionBlockingNoLeaves = 5,
}

impl HeightmapKind {
    /// Every kind, in id order.
    pub const ALL: [Self; 6] = [
        Self::WorldSurfaceWg,
        Self::WorldSurface,
        Self::OceanFloorWg,
        Self::OceanFloor,
        Self::MotionBlocking,
        Self::MotionBlockingNoLeaves,
    ];

    /// The kinds a FULL chunk keeps and maintains (`ChunkStatus.FULL.heightmapsAfter()`, V
    /// `ChunkStatus.java:18-20`), in id order.
    pub const FINAL: [Self; 4] = [
        Self::WorldSurface,
        Self::OceanFloor,
        Self::MotionBlocking,
        Self::MotionBlockingNoLeaves,
    ];

    /// The kinds sent to clients (`Usage.CLIENT`), in id order.
    pub const CLIENT: [Self; 3] = [
        Self::WorldSurface,
        Self::MotionBlocking,
        Self::MotionBlockingNoLeaves,
    ];

    /// The id used on the wire (`Heightmap.Types` id).
    pub const fn network_id(self) -> u8 {
        self as u8
    }

    /// The key under `Heightmaps` in chunk NBT, e.g. `MOTION_BLOCKING`.
    pub const fn nbt_name(self) -> &'static str {
        match self {
            Self::WorldSurfaceWg => "WORLD_SURFACE_WG",
            Self::WorldSurface => "WORLD_SURFACE",
            Self::OceanFloorWg => "OCEAN_FLOOR_WG",
            Self::OceanFloor => "OCEAN_FLOOR",
            Self::MotionBlocking => "MOTION_BLOCKING",
            Self::MotionBlockingNoLeaves => "MOTION_BLOCKING_NO_LEAVES",
        }
    }

    /// The kind with NBT key `name` (exact, case-sensitive, like vanilla's codec).
    pub fn from_nbt_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.nbt_name() == name)
    }

    /// Whether block `state` counts for this kind (the kind's `isOpaque` predicate, V
    /// `Heightmap.java:147-158`). The `_WG` kinds use the predicate of their FINAL twin.
    pub fn matches(self, state: u16) -> bool {
        self.matches_flags(block_flags(state))
    }

    const fn matches_flags(self, flags: u8) -> bool {
        let mask = match self {
            Self::WorldSurfaceWg | Self::WorldSurface => NOT_AIR,
            Self::OceanFloorWg | Self::OceanFloor => MOTION_TAG,
            Self::MotionBlocking => MOTION_TAG | FLUID,
            Self::MotionBlockingNoLeaves => MOTION_NO_LEAVES_TAG | FLUID,
        };
        flags & mask != 0
    }

    const fn index(self) -> usize {
        self as usize
    }
}

/// [`Heightmaps::set_raw`] got a long array of the wrong length. Vanilla logs `Ignoring
/// heightmap data ... size does not match` and re-primes that heightmap (R16).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("expected {expected} longs, got {actual}")]
pub struct WrongLength {
    /// Longs required for the world height.
    pub expected: usize,
    /// Longs supplied.
    pub actual: usize,
}

/// The heightmaps a chunk stores, at most one per kind, for a world `height` blocks high.
///
/// Each one has 256 entries (index `x + z * 16`) of [`Heightmaps::bits_for_height`] bits; an
/// entry is the first free height above the highest matching block, counted from the bottom
/// of the world (0 = nothing matches).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heightmaps {
    height: usize,
    maps: [Option<BitStorage>; 6],
}

impl Heightmaps {
    /// No heightmaps, for a world `height` blocks high.
    pub fn new(height: usize) -> Self {
        Self {
            height,
            maps: Default::default(),
        }
    }

    /// Bits per entry for a world `height` blocks high: `ceil_log2(height + 1)` (9 for both 384
    /// and 256).
    pub fn bits_for_height(height: usize) -> u32 {
        ceil_log2(u32::try_from(height.saturating_add(1)).unwrap_or(u32::MAX))
    }

    /// The world height these heightmaps describe.
    pub fn height(&self) -> usize {
        self.height
    }

    /// Longs per heightmap at this height (37 for 384 and 256), the only length
    /// [`Heightmaps::set_raw`] accepts.
    pub fn word_count(&self) -> usize {
        BitStorage::word_count(Self::bits_for_height(self.height), 256)
    }

    /// The stored heightmap of `kind`, if any.
    pub fn get(&self, kind: HeightmapKind) -> Option<&BitStorage> {
        self.maps[kind.index()].as_ref()
    }

    /// Stores `kind` from its raw longs, verbatim (padding bits included). Fails, storing
    /// nothing, unless the length is exactly [`Heightmaps::word_count`].
    pub fn set_raw(&mut self, kind: HeightmapKind, words: Vec<u64>) -> Result<(), WrongLength> {
        let storage = BitStorage::from_words(Self::bits_for_height(self.height), 256, words)
            .map_err(|wrong| WrongLength {
                expected: wrong.expected,
                actual: wrong.actual,
            })?;
        self.maps[kind.index()] = Some(storage);
        Ok(())
    }

    /// Removes and returns the heightmap of `kind`.
    pub fn remove(&mut self, kind: HeightmapKind) -> Option<BitStorage> {
        self.maps[kind.index()].take()
    }

    /// The stored heightmaps in id order (the order chunk NBT is written in).
    pub fn iter(&self) -> impl Iterator<Item = (HeightmapKind, &BitStorage)> {
        HeightmapKind::ALL
            .into_iter()
            .zip(&self.maps)
            .filter_map(|(kind, map)| map.as_ref().map(|map| (kind, map)))
    }

    /// Whether no heightmap is stored.
    pub fn is_empty(&self) -> bool {
        self.maps.iter().all(Option::is_none)
    }

    pub(crate) fn set(&mut self, kind: HeightmapKind, storage: BitStorage) {
        self.maps[kind.index()] = Some(storage);
    }

    pub(crate) fn get_mut(&mut self, kind: HeightmapKind) -> Option<&mut BitStorage> {
        self.maps[kind.index()].as_mut()
    }
}

/// Block state at `offset` blocks above the bottom of the world in column `(x, z)`.
fn block_at(sections: &[Arc<Section>], x: usize, offset: usize, z: usize) -> u16 {
    sections
        .get(offset / 16)
        .map_or(0, |section| section.block(x, offset % 16, z))
}

/// Fresh heightmaps of `kinds` computed from the blocks, like vanilla `primeHeightmaps` (V
/// `Heightmap.java:41-80`).
///
/// Each column is scanned from the top of the highest section that is not only air (the
/// bottom section if there is none) down to the bottom. Only `minecraft:air` is skipped
/// untested; the first block matching a kind sets that kind's entry. Columns where nothing
/// matches stay 0.
pub(crate) fn prime(sections: &[Arc<Section>], kinds: &[HeightmapKind]) -> Vec<BitStorage> {
    // At most six distinct kinds, so one bit each fits in a byte.
    let mut unique: Vec<HeightmapKind> = Vec::with_capacity(HeightmapKind::ALL.len());
    for kind in kinds {
        if !unique.contains(kind) {
            unique.push(*kind);
        }
    }
    let bits = Heightmaps::bits_for_height(sections.len() * 16);
    let mut maps: Vec<BitStorage> = unique.iter().map(|_| BitStorage::new(bits, 256)).collect();
    if !sections.is_empty() && !unique.is_empty() {
        let start = sections
            .iter()
            .rposition(|section| !section.is_empty())
            .map_or(16, |index| (index + 1) * 16);
        let all = (1u8 << unique.len()) - 1;
        for z in 0..16 {
            for x in 0..16 {
                let column = x + z * 16;
                let mut remaining = all;
                // One section read per 16 offsets, instead of one block resolve each.
                let mut cached_section = usize::MAX;
                let mut flags_column = [0u8; 16];
                for offset in (0..start).rev() {
                    let section_index = offset / 16;
                    if section_index != cached_section {
                        cached_section = section_index;
                        sections[section_index].column_flags(x, z, &mut flags_column);
                    }
                    let flags = flags_column[offset % 16];
                    if flags & PLAIN_AIR != 0 {
                        continue;
                    }
                    for (i, kind) in unique.iter().enumerate() {
                        if remaining & (1 << i) != 0 && kind.matches_flags(flags) {
                            maps[i].set(column, u32::try_from(offset + 1).unwrap_or_default());
                            remaining &= !(1 << i);
                        }
                    }
                    if remaining == 0 {
                        break;
                    }
                }
            }
        }
    }
    kinds
        .iter()
        .map(|kind| {
            unique
                .iter()
                .position(|k| k == kind)
                .map_or_else(|| BitStorage::new(bits, 256), |i| maps[i].clone())
        })
        .collect()
}

/// Vanilla `Heightmap.update` (V `Heightmap.java:82-109`) after the block at column `(x, z)`,
/// `offset` blocks above the bottom of the world, became `state` (whose block flags are
/// `flags`); `sections` already hold the new block. Keeps a correct heightmap equal to a
/// fresh [`prime`].
pub(crate) fn update(
    storage: &mut BitStorage,
    kind: HeightmapKind,
    sections: &[Arc<Section>],
    (x, offset, z): (usize, usize, usize),
    flags: u8,
) {
    let column = x + z * 16;
    let first_available = i64::from(storage.get(column));
    let y = i64::try_from(offset).unwrap_or(i64::MAX);
    if y <= first_available - 2 {
        return;
    }
    if kind.matches_flags(flags) {
        if y >= first_available {
            storage.set(column, u32::try_from(offset + 1).unwrap_or_default());
        }
    } else if first_available - 1 == y {
        // One table resolution for the whole downward scan, not one per block looked at.
        let table = crate::block_flags::flags_table();
        let below = (0..offset)
            .rev()
            .find(|&below| kind.matches_flags(table[usize::from(block_at(sections, x, below, z))]));
        let value = below.map_or(0, |below| u32::try_from(below + 1).unwrap_or_default());
        storage.set(column, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prime_reads_a_chunk_solid_to_its_top() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        let section = Arc::new(Section::filled(stone, 0));
        let sections = vec![section; 4];
        let maps = prime(&sections, &HeightmapKind::FINAL);
        for (kind, map) in HeightmapKind::FINAL.iter().zip(maps) {
            for column in 0..256 {
                assert_eq!(map.get(column), 64, "{kind:?} {column}");
            }
        }
    }

    #[test]
    fn kinds_match_vanilla_ids_and_names() {
        for (id, kind) in HeightmapKind::ALL.into_iter().enumerate() {
            assert_eq!(usize::from(kind.network_id()), id);
            assert_eq!(HeightmapKind::from_nbt_name(kind.nbt_name()), Some(kind));
        }
        assert_eq!(HeightmapKind::MotionBlocking.network_id(), 4);
        assert_eq!(
            HeightmapKind::MotionBlockingNoLeaves.nbt_name(),
            "MOTION_BLOCKING_NO_LEAVES"
        );
        assert_eq!(HeightmapKind::from_nbt_name("motion_blocking"), None);
        assert_eq!(HeightmapKind::from_nbt_name("LIGHT_BLOCKING"), None);
        let client: Vec<u8> = HeightmapKind::CLIENT
            .iter()
            .map(|k| k.network_id())
            .collect();
        assert_eq!(client, [1, 4, 5]);
        let final_ids: Vec<u8> = HeightmapKind::FINAL
            .iter()
            .map(|k| k.network_id())
            .collect();
        assert_eq!(final_ids, [1, 3, 4, 5]);
    }

    #[test]
    fn predicates() {
        use HeightmapKind::{
            MotionBlocking, MotionBlockingNoLeaves, OceanFloor, OceanFloorWg, WorldSurface,
            WorldSurfaceWg,
        };
        plank_mojang::testing::install_registries().expect("official server jar");
        let state = |name: &str, props: &[(&str, &str)]| {
            plank_data::blocks::block(name)
                .unwrap()
                .state_with(props)
                .unwrap()
        };
        let stone = state("minecraft:stone", &[]);
        let water = state("minecraft:water", &[]);
        let leaves = state("minecraft:oak_leaves", &[("waterlogged", "false")]);
        let cave_air = state("minecraft:cave_air", &[]);
        let grass = state("minecraft:short_grass", &[]);
        let row = |s: u16| HeightmapKind::ALL.map(|k| k.matches(s));
        assert_eq!(row(stone), [true; 6]);
        assert_eq!(row(0), [false; 6]);
        assert_eq!(row(cave_air), [false; 6]);
        assert_eq!(row(water), [true, true, false, false, true, true]);
        assert_eq!(row(leaves), [true, true, true, true, true, false]);
        assert_eq!(row(grass), [true, true, false, false, false, false]);
        // `_WG` kinds share their FINAL twin's predicate.
        for s in [stone, water, leaves, grass] {
            assert_eq!(WorldSurfaceWg.matches(s), WorldSurface.matches(s));
            assert_eq!(OceanFloorWg.matches(s), OceanFloor.matches(s));
        }
        assert!(MotionBlocking.matches(leaves) && !MotionBlockingNoLeaves.matches(leaves));
    }

    #[test]
    fn set_raw_checks_the_length_and_keeps_words() {
        let mut maps = Heightmaps::new(384);
        assert_eq!(Heightmaps::bits_for_height(384), 9);
        assert_eq!(Heightmaps::bits_for_height(256), 9);
        assert_eq!(Heightmaps::bits_for_height(16), 5);
        assert_eq!(maps.word_count(), 37);
        assert!(maps.is_empty());
        assert_eq!(
            maps.set_raw(HeightmapKind::OceanFloor, vec![0; 36]),
            Err(WrongLength {
                expected: 37,
                actual: 36
            })
        );
        assert!(maps.get(HeightmapKind::OceanFloor).is_none());
        // Padding bits (the top bit of each long at 9 bits) are kept verbatim.
        let words = vec![u64::MAX; 37];
        maps.set_raw(HeightmapKind::OceanFloor, words.clone())
            .unwrap();
        maps.set_raw(HeightmapKind::WorldSurfaceWg, vec![0; 37])
            .unwrap();
        assert_eq!(
            maps.get(HeightmapKind::OceanFloor).unwrap().words(),
            words.as_slice()
        );
        let kinds: Vec<HeightmapKind> = maps.iter().map(|(k, _)| k).collect();
        assert_eq!(
            kinds,
            [HeightmapKind::WorldSurfaceWg, HeightmapKind::OceanFloor]
        );
        assert!(maps.remove(HeightmapKind::OceanFloor).is_some());
        assert!(maps.remove(HeightmapKind::OceanFloor).is_none());
        assert_eq!(maps.iter().count(), 1);
        assert_eq!(
            WrongLength {
                expected: 37,
                actual: 36
            }
            .to_string(),
            "expected 37 longs, got 36"
        );
    }
}
