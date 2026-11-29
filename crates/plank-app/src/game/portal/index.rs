//! The level's nether portal points of interest (M12 Q2, decision D5): vanilla's `PoiManager`
//! for `minecraft:nether_portal`, kept in memory instead of the `poi/` files.
//!
//! A chunk joins the index when it is read: when its holder becomes `Ready`, or when a portal
//! search loads it only to read it (a probe, vanilla's `ensureLoadedAndValid` load at
//! `EMPTY`). Its sections are read like `PoiSection.refresh`: a section whose palette holds no
//! nether portal state is skipped without looking at its blocks. Block writes keep the index
//! current. A chunk that unloads keeps its points, as vanilla's files do, until it is read
//! again.

use std::collections::BTreeSet;

use plank_game::fire::is_portal;
use plank_types::{BlockPos, ChunkPos};
use plank_world::{Chunk, Palette};
use rustc_hash::{FxHashMap, FxHashSet};

/// The nether portal blocks of the chunks read so far; see the module documentation.
#[derive(Debug, Default)]
pub(crate) struct PortalIndex {
    /// The portal blocks of each read chunk that has any, ordered by (x, y, z).
    by_chunk: FxHashMap<ChunkPos, BTreeSet<(i32, i32, i32)>>,
    /// The chunks read at least once.
    scanned: FxHashSet<ChunkPos>,
}

impl PortalIndex {
    /// Reads the portal blocks of `chunk` (replacing what the index knew of it).
    pub fn scan(&mut self, chunk: &Chunk) {
        let pos = chunk.pos();
        self.scanned.insert(pos);
        let mut found = BTreeSet::new();
        let min_y = chunk.min_y();
        for (index, section) in chunk.sections().iter().enumerate() {
            let blocks = section.blocks();
            let maybe = match blocks.palette() {
                Palette::Single(id) => u16::try_from(*id).is_ok_and(is_portal),
                Palette::Indirect(ids) => {
                    ids.iter().any(|id| u16::try_from(*id).is_ok_and(is_portal))
                }
                Palette::Global => true,
            };
            if !maybe {
                continue;
            }
            let base_y = min_y + i32::try_from(index).unwrap_or(0) * 16;
            for y in 0..16 {
                for z in 0..16 {
                    for x in 0..16 {
                        if is_portal(section.block(x, y, z)) {
                            let (x, y, z) = (
                                i32::try_from(x).unwrap_or(0),
                                i32::try_from(y).unwrap_or(0),
                                i32::try_from(z).unwrap_or(0),
                            );
                            found.insert(((pos.x << 4) + x, base_y + y, (pos.z << 4) + z));
                        }
                    }
                }
            }
        }
        if found.is_empty() {
            self.by_chunk.remove(&pos);
        } else {
            self.by_chunk.insert(pos, found);
        }
    }

    /// A block at `pos` changed from `old` to `new` (in a loaded chunk).
    pub fn on_write(&mut self, pos: BlockPos, old: u16, new: u16) {
        let (was, is) = (is_portal(old), is_portal(new));
        if was == is {
            return;
        }
        let chunk = pos.chunk();
        let key = (pos.x, pos.y, pos.z);
        if is {
            self.by_chunk.entry(chunk).or_default().insert(key);
        } else if let Some(set) = self.by_chunk.get_mut(&chunk) {
            set.remove(&key);
            if set.is_empty() {
                self.by_chunk.remove(&chunk);
            }
        }
    }

    /// The chunk at `pos` was looked at and has nothing to read (missing or unfinished on
    /// disk): it holds no portal block.
    pub fn mark_scanned(&mut self, pos: ChunkPos) {
        self.scanned.insert(pos);
        self.by_chunk.remove(&pos);
    }

    /// Whether the chunk at `pos` was read.
    pub fn is_scanned(&self, pos: ChunkPos) -> bool {
        self.scanned.contains(&pos)
    }

    /// `PoiManager.getInSquare`: the known portal blocks of the chunks within
    /// `floorDiv(radius, 16) + 1` of `center`'s chunk whose X and Z lie within `radius` of
    /// `center`'s, chunk by chunk (X, then Z), each ordered by (x, y, z).
    pub fn in_square(&self, center: BlockPos, radius: i32) -> Vec<BlockPos> {
        let chunk_radius = radius.div_euclid(16) + 1;
        let middle = center.chunk();
        let mut out = Vec::new();
        for x in middle.x - chunk_radius..=middle.x + chunk_radius {
            for z in middle.z - chunk_radius..=middle.z + chunk_radius {
                let Some(set) = self.by_chunk.get(&ChunkPos::new(x, z)) else {
                    continue;
                };
                out.extend(
                    set.iter()
                        .filter(|(px, _, pz)| {
                            (px - center.x).abs() <= radius && (pz - center.z).abs() <= radius
                        })
                        .map(|&(px, py, pz)| BlockPos::new(px, py, pz)),
                );
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use plank_data::dimension::dimension_type;

    use super::*;

    #[test]
    fn scans_and_follows_writes() {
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
    }
}
