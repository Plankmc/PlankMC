//! The level's points of interest (M12 Q2, decision D5; M11c1 decision L6): vanilla's
//! `PoiManager` for `minecraft:nether_portal` and `minecraft:lightning_rod`, kept in memory
//! instead of the `poi/` files (one set per type and section, as `PoiSection.byType`).
//!
//! A chunk joins the index when it is read: when its holder becomes `Ready`, or when a portal
//! search loads it only to read it (a probe, vanilla's `ensureLoadedAndValid` load at
//! `EMPTY`). Its sections are read like `PoiManager.checkConsistencyWithBlocks`: a section the
//! index already holds is kept as it is (a held section is valid and never refreshed); any
//! other section whose palette holds a nether portal state is read block by block in
//! `SectionPos.blocksInside` order (x, then y, then z). Block writes keep the index current.
//! A chunk that unloads keeps its points, as vanilla's in-memory sections do, until it is read
//! again.
//!
//! **Order** (M12 Q3). Ties between equally close portals go to the first candidate, so the
//! candidates come in the order Paper's search walks them (`PoiAccess.findAnyPoiRecords`,
//! which replaces vanilla's `getInSquare`): chunk rows by z, chunks by x within a row, the
//! sections from the bottom, and within a section the iteration order of its `HashSet` of
//! records (`PoiSet`). Paper only walks the sections within the radius of the centre's y.
//! Known gaps: a `HashSet` bin turned into a tree (9 records of one section in one bin of a
//! table of 64 or more) is taken in insertion order, and Paper's reload of an unloaded chunk's
//! points from its `poi/` file (in the file's record order) is not modelled.

use std::collections::BTreeMap;

use plank_game::blocks::beehive::is_hive;
use plank_game::blocks::lightning_rod::is_rod;
use plank_game::fire::is_portal;
use plank_types::{BlockPos, ChunkPos};
use plank_world::{Chunk, Palette};
use rustc_hash::{FxHashMap, FxHashSet};

/// `HashMap.TREEIFY_THRESHOLD`: the bin length past which Java turns a bin into a tree.
const TREEIFY_THRESHOLD: usize = 8;
/// `HashMap.MIN_TREEIFY_CAPACITY`: below this table size a long bin doubles the table instead.
const MIN_TREEIFY_CAPACITY: usize = 64;
/// `HashMap.DEFAULT_INITIAL_CAPACITY`.
const INITIAL_CAPACITY: usize = 16;

/// One section's records of one type: `java.util.HashSet<PoiRecord>`, kept as Java's table so
/// it iterates in Java's order (bins in index order, each in insertion order). A record hashes
/// as its position (`Vec3i.hashCode`).
#[derive(Debug, Default, Clone)]
struct PoiSet {
    /// The bins; empty before the first insertion (Java allocates the table lazily).
    table: Vec<Vec<BlockPos>>,
    /// The number of records.
    size: usize,
}

/// `HashMap.hash` of `Vec3i.hashCode`: `(y + z * 31) * 31 + x`, with its high half folded in.
fn java_hash(pos: BlockPos) -> u32 {
    let h = pos
        .y
        .wrapping_add(pos.z.wrapping_mul(31))
        .wrapping_mul(31)
        .wrapping_add(pos.x)
        .cast_unsigned();
    h ^ (h >> 16)
}

impl PoiSet {
    /// The bin of `pos` in the current table.
    fn bin(&self, pos: BlockPos) -> usize {
        usize::try_from(java_hash(pos)).unwrap_or(0) & (self.table.len() - 1)
    }

    /// `HashSet.add`: appended to its bin; a bin that already had 8 records doubles a table
    /// smaller than 64 (`treeifyBin`), then a size above three quarters of the table doubles
    /// it.
    fn insert(&mut self, pos: BlockPos) {
        if self.table.is_empty() {
            self.resize();
        }
        let bin = self.bin(pos);
        if self.table[bin].contains(&pos) {
            return;
        }
        let before = self.table[bin].len();
        self.table[bin].push(pos);
        if before >= TREEIFY_THRESHOLD && self.table.len() < MIN_TREEIFY_CAPACITY {
            self.resize();
        }
        self.size += 1;
        if self.size > self.table.len() / 4 * 3 {
            self.resize();
        }
    }

    /// `HashSet.remove`: the bin keeps the others' order; the table never shrinks.
    fn remove(&mut self, pos: BlockPos) {
        if self.table.is_empty() {
            return;
        }
        let bin = self.bin(pos);
        if let Some(at) = self.table[bin].iter().position(|p| *p == pos) {
            self.table[bin].remove(at);
            self.size -= 1;
        }
    }

    /// `HashMap.resize`: the table doubles (16 at first); each bin splits in two keeping its
    /// order.
    fn resize(&mut self) {
        let capacity = (self.table.len() * 2).max(INITIAL_CAPACITY);
        let old = std::mem::replace(&mut self.table, vec![Vec::new(); capacity]);
        for pos in old.into_iter().flatten() {
            let bin = self.bin(pos);
            self.table[bin].push(pos);
        }
    }

    /// The records in Java's iteration order.
    fn iter(&self) -> impl Iterator<Item = BlockPos> + '_ {
        self.table.iter().flatten().copied()
    }
}

/// The point-of-interest types the index holds (M11c1 decision L6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PoiKind {
    /// `minecraft:nether_portal`.
    NetherPortal,
    /// `minecraft:lightning_rod`: every state of the eight copper rods.
    LightningRod,
    /// `minecraft:beehive` (M11d BE).
    Beehive,
    /// `minecraft:bee_nest` (M11d BE).
    BeeNest,
}

impl PoiKind {
    /// The type of `state`, if it is a point of interest the index holds.
    fn of(state: u16) -> Option<Self> {
        if is_portal(state) {
            Some(Self::NetherPortal)
        } else if is_rod(state) {
            Some(Self::LightningRod)
        } else if is_hive(state) {
            if plank_game::blocks::families::state::name(state) == "minecraft:bee_nest" {
                Some(Self::BeeNest)
            } else {
                Some(Self::Beehive)
            }
        } else {
            None
        }
    }
}

/// One section's records, a set per type (`PoiSection.byType`).
#[derive(Debug, Default, Clone)]
struct PoiSection {
    portals: PoiSet,
    rods: PoiSet,
    /// M11d BE: the beehives and the bee nests.
    hives: PoiSet,
    nests: PoiSet,
}

impl PoiSection {
    const fn set_mut(&mut self, kind: PoiKind) -> &mut PoiSet {
        match kind {
            PoiKind::NetherPortal => &mut self.portals,
            PoiKind::LightningRod => &mut self.rods,
            PoiKind::Beehive => &mut self.hives,
            PoiKind::BeeNest => &mut self.nests,
        }
    }

    const fn set(&self, kind: PoiKind) -> &PoiSet {
        match kind {
            PoiKind::NetherPortal => &self.portals,
            PoiKind::LightningRod => &self.rods,
            PoiKind::Beehive => &self.hives,
            PoiKind::BeeNest => &self.nests,
        }
    }
}

/// The level's points of interest (nether portals and, since M11c1, lightning rods) of the
/// chunks read so far; see the module documentation.
#[derive(Debug, Default)]
pub(crate) struct PortalIndex {
    /// The sections the index holds, by chunk and section y.
    by_chunk: FxHashMap<ChunkPos, BTreeMap<i32, PoiSection>>,
    /// The chunks read at least once.
    scanned: FxHashSet<ChunkPos>,
}

impl PortalIndex {
    /// Reads the points of interest of `chunk`'s sections the index does not hold yet.
    pub fn scan(&mut self, chunk: &Chunk) {
        let pos = chunk.pos();
        self.scanned.insert(pos);
        let first_section = chunk.min_y() >> 4;
        let poi = |id: &u32| u16::try_from(*id).ok().and_then(PoiKind::of).is_some();
        for (index, section) in chunk.sections().iter().enumerate() {
            let section_y = first_section + i32::try_from(index).unwrap_or(0);
            if self
                .by_chunk
                .get(&pos)
                .is_some_and(|sections| sections.contains_key(&section_y))
            {
                continue;
            }
            let maybe = match section.blocks().palette() {
                Palette::Single(id) => poi(id),
                Palette::Indirect(ids) => ids.iter().any(poi),
                Palette::Global => true,
            };
            if !maybe {
                continue;
            }
            let at = |v: usize| i32::try_from(v).unwrap_or(0);
            let mut records = PoiSection::default();
            for z in 0..16 {
                for y in 0..16 {
                    for x in 0..16 {
                        if let Some(kind) = PoiKind::of(section.block(x, y, z)) {
                            records.set_mut(kind).insert(BlockPos::new(
                                (pos.x << 4) + at(x),
                                (section_y << 4) + at(y),
                                (pos.z << 4) + at(z),
                            ));
                        }
                    }
                }
            }
            self.by_chunk
                .entry(pos)
                .or_default()
                .insert(section_y, records);
        }
    }

    /// A block at `pos` changed from `old` to `new` (in a loaded chunk).
    pub fn on_write(&mut self, pos: BlockPos, old: u16, new: u16) {
        let (was, is) = (PoiKind::of(old), PoiKind::of(new));
        if was == is {
            return;
        }
        let sections = self.by_chunk.entry(pos.chunk()).or_default();
        if let Some(kind) = was
            && let Some(section) = sections.get_mut(&(pos.y >> 4))
        {
            section.set_mut(kind).remove(pos);
        }
        if let Some(kind) = is {
            sections
                .entry(pos.y >> 4)
                .or_default()
                .set_mut(kind)
                .insert(pos);
        }
    }

    /// The chunk at `pos` was looked at and has nothing to read (missing or unfinished on
    /// disk): it holds no point of interest.
    pub fn mark_scanned(&mut self, pos: ChunkPos) {
        self.scanned.insert(pos);
        self.by_chunk.remove(&pos);
    }

    /// Whether the chunk at `pos` was read.
    pub fn is_scanned(&self, pos: ChunkPos) -> bool {
        self.scanned.contains(&pos)
    }

    /// [`PortalIndex::in_square_of`] for nether portals.
    pub fn in_square(&self, center: BlockPos, radius: i32) -> Vec<BlockPos> {
        self.in_square_of(PoiKind::NetherPortal, center, radius)
    }

    /// Paper's `PoiManager.getInSquare` (`PoiAccess.findAnyPoiRecords`): the known points of
    /// type `kind` in the sections from `(center - radius) >> 4` to `(center + radius) >> 4`
    /// on each axis whose X and Z lie within `radius` of `center`'s, in the order of the
    /// module documentation.
    pub fn in_square_of(&self, kind: PoiKind, center: BlockPos, radius: i32) -> Vec<BlockPos> {
        let low = |v: i32| v.saturating_sub(radius) >> 4;
        let high = |v: i32| v.saturating_add(radius) >> 4;
        let mut out = Vec::new();
        for z in low(center.z)..=high(center.z) {
            for x in low(center.x)..=high(center.x) {
                let Some(sections) = self.by_chunk.get(&ChunkPos::new(x, z)) else {
                    continue;
                };
                for (_, section) in sections.range(low(center.y)..=high(center.y)) {
                    out.extend(section.set(kind).iter().filter(|p| {
                        (p.x - center.x).abs() <= radius && (p.z - center.z).abs() <= radius
                    }));
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use plank_data::dimension::dimension_type;
    use plank_game::fire::portal::forcer::find_closest_portal;

    use super::*;

    #[test]
    fn scans_and_follows_writes() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let overworld = dimension_type("minecraft:overworld").unwrap();
        let mut chunk = Chunk::empty(ChunkPos::new(1, -1), overworld, 0);
        let portal = plank_game::fire::portal_default();
        chunk.set_block_state(3, 70, 4, portal);
        let mut index = PortalIndex::default();
        assert!(!index.is_scanned(ChunkPos::new(1, -1)));
        index.scan(&chunk);
        assert!(index.is_scanned(ChunkPos::new(1, -1)));
        let center = BlockPos::new(16, 64, -16);
        assert_eq!(
            index.in_square(center, 16),
            vec![BlockPos::new(19, 70, -12)]
        );
        assert!(index.in_square(BlockPos::new(100, 64, 0), 16).is_empty());
        index.on_write(BlockPos::new(20, 71, -12), 0, portal);
        assert_eq!(index.in_square(center, 16).len(), 2);
        index.on_write(BlockPos::new(19, 70, -12), portal, 0);
        assert_eq!(
            index.in_square(center, 16),
            vec![BlockPos::new(20, 71, -12)]
        );
        // Paper walks only the sections within the radius of the centre's y.
        assert!(index.in_square(BlockPos::new(16, 20, -16), 16).is_empty());
    }

    /// M12 Q3: equally close portals go to the first in Paper's walk: chunk rows by z before
    /// chunks by x, and within a section the `HashSet`'s bin order, not the scan order.
    #[test]
    fn ties_follow_papers_walk() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let portal = plank_game::fire::portal_default();
        let mut index = PortalIndex::default();
        // (3, 64, -4) in chunk (0, -1) and (-4, 64, 3) in chunk (-1, 0): both 25 away.
        index.on_write(BlockPos::new(-4, 64, 3), 0, portal);
        index.on_write(BlockPos::new(3, 64, -4), 0, portal);
        let center = BlockPos::new(0, 64, 0);
        let found = find_closest_portal(
            &plank_game::world::WorldBorder::new(),
            index.in_square(center, 16),
            center,
            16,
            None,
        );
        assert_eq!(found, Some(BlockPos::new(3, 64, -4)));

        // One section: (5, 64, 8) is read first but hashes to bin 13, (11, 64, 8) to bin 3.
        let overworld = dimension_type("minecraft:overworld").unwrap();
        let mut chunk = Chunk::empty(ChunkPos::new(0, 0), overworld, 0);
        chunk.set_block_state(5, 64, 8, portal);
        chunk.set_block_state(11, 64, 8, portal);
        let mut index = PortalIndex::default();
        index.scan(&chunk);
        let center = BlockPos::new(8, 64, 8);
        assert_eq!(
            index.in_square(center, 16),
            vec![BlockPos::new(11, 64, 8), BlockPos::new(5, 64, 8)]
        );
        let found = find_closest_portal(
            &plank_game::world::WorldBorder::new(),
            index.in_square(center, 16),
            center,
            16,
            None,
        );
        assert_eq!(found, Some(BlockPos::new(11, 64, 8)));
    }

    /// M11c1 L6: lightning rods are a second type, read and written like portals.
    #[test]
    fn holds_lightning_rods_apart_from_portals() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let overworld = dimension_type("minecraft:overworld").unwrap();
        let rod = plank_data::blocks::default_state("minecraft:waxed_lightning_rod").unwrap();
        let portal = plank_game::fire::portal_default();
        let mut chunk = Chunk::empty(ChunkPos::new(0, 0), overworld, 0);
        chunk.set_block_state(2, 70, 2, rod);
        chunk.set_block_state(3, 70, 2, portal);
        let mut index = PortalIndex::default();
        index.scan(&chunk);
        let center = BlockPos::new(0, 64, 0);
        assert_eq!(
            index.in_square_of(PoiKind::LightningRod, center, 128),
            vec![BlockPos::new(2, 70, 2)]
        );
        assert_eq!(index.in_square(center, 128), vec![BlockPos::new(3, 70, 2)]);
        index.on_write(BlockPos::new(2, 70, 2), rod, portal);
        assert!(
            index
                .in_square_of(PoiKind::LightningRod, center, 128)
                .is_empty()
        );
        assert_eq!(index.in_square(center, 128).len(), 2);
    }

    /// The emulated `HashSet` doubles past three quarters full and keeps each bin's order.
    #[test]
    fn poi_set_grows_like_java() {
        let mut set = PoiSet::default();
        for x in 0..13 {
            set.insert(BlockPos::new(x, 0, 0));
        }
        assert_eq!(set.table.len(), 32);
        let order: Vec<i32> = set.iter().map(|p| p.x).collect();
        assert_eq!(order, (0..13).collect::<Vec<_>>());
        set.remove(BlockPos::new(4, 0, 0));
        assert_eq!(set.size, 12);
        assert_eq!(set.table.len(), 32);
    }
    /// M11d BE: beehives and bee nests are points of interest, kept apart like the rods.
    #[test]
    fn holds_beehives_and_nests() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let overworld = dimension_type("minecraft:overworld").unwrap();
        let hive = plank_data::blocks::default_state("minecraft:beehive").unwrap();
        let nest = plank_data::blocks::default_state("minecraft:bee_nest").unwrap();
        let mut chunk = Chunk::empty(ChunkPos::new(0, 0), overworld, 0);
        chunk.set_block_state(2, 70, 2, hive);
        chunk.set_block_state(3, 70, 2, nest);
        let mut index = PortalIndex::default();
        index.scan(&chunk);
        let center = BlockPos::new(0, 64, 0);
        assert_eq!(
            index.in_square_of(PoiKind::Beehive, center, 128),
            vec![BlockPos::new(2, 70, 2)]
        );
        assert_eq!(
            index.in_square_of(PoiKind::BeeNest, center, 128),
            vec![BlockPos::new(3, 70, 2)]
        );
        index.on_write(BlockPos::new(2, 70, 2), hive, 0);
        assert!(index.in_square_of(PoiKind::Beehive, center, 128).is_empty());
    }
}
