//! `PathTypeCache` (M11a design §3.5 PF, P3.4): 4096 direct-mapped slots of the raw path
//! type, invalidated by block updates.
//!
//! Only the raw type (`getPathTypeFromState`) is cached. A miss computes the type and
//! overwrites the slot; [`invalidate`] empties a slot only when it holds that position. Block
//! changes without a client update (flag 2) leave the entry stale, which is the cache's one
//! observable effect.

use plank_types::BlockPos;

use super::types::{PathType, raw_path_type};
use crate::world::BlockWorld;

const SIZE: usize = 4096;
const MASK: u64 = 4095;
/// An empty slot (vanilla's `null` type).
const EMPTY: u8 = u8::MAX;

/// `PathTypeCache`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathTypeCache {
    /// The position (`BlockPos.asLong`) of each slot; allocated on first use.
    positions: Vec<i64>,
    /// The type of each slot (`EMPTY`: none).
    types: Vec<u8>,
}

/// fastutil's `HashCommon.mix`.
fn mix(key: i64) -> u64 {
    #[allow(clippy::cast_sign_loss, reason = "vanilla mixes the long's bits")]
    let mut h = (key as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    h ^= h >> 32;
    h ^ (h >> 16)
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "the index is masked to 12 bits"
)]
fn index(key: i64) -> usize {
    (mix(key) & MASK) as usize
}

impl PathTypeCache {
    /// `getOrCompute(level, pos)`: the cached raw type of `pos`, computed from `world` on a
    /// miss.
    pub fn get_or_compute(&mut self, world: &dyn BlockWorld, pos: BlockPos) -> PathType {
        if self.positions.is_empty() {
            self.positions = vec![0; SIZE];
            self.types = vec![EMPTY; SIZE];
        }
        let key = pos.pack();
        let i = index(key);
        if self.positions[i] == key
            && let Some(t) = PathType::from_ordinal(self.types[i])
        {
            return t;
        }
        let t = raw_path_type(world, pos);
        self.positions[i] = key;
        self.types[i] = t as u8;
        t
    }

    /// The cached type of `pos`, if its slot holds it (no compute).
    pub fn peek(&self, pos: BlockPos) -> Option<PathType> {
        let key = pos.pack();
        let i = index(key);
        if self.positions.get(i) == Some(&key) {
            self.types.get(i).copied().and_then(PathType::from_ordinal)
        } else {
            None
        }
    }

    /// `invalidate(pos)`: forgets `pos` when its slot holds it.
    pub fn invalidate(&mut self, pos: BlockPos) {
        let key = pos.pack();
        let i = index(key);
        if self.positions.get(i) == Some(&key)
            && let Some(slot) = self.types.get_mut(i)
        {
            *slot = EMPTY;
        }
    }

    /// Empties every slot (the oracle starts each path case from an empty cache).
    pub fn clear(&mut self) {
        self.types.fill(EMPTY);
    }
}

/// `PathTypeCache.invalidate(pos)` of the level's cache (called by
/// `navigation::on_block_updated`, that is by `world::set_block` with a client update).
pub fn invalidate(world: &mut dyn BlockWorld, pos: BlockPos) {
    world.context().path_cache.invalidate(pos);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::flags::UpdateFlags;
    use crate::world::memory::MemoryWorld;

    fn state(text: &str) -> u16 {
        crate::entity::nbt::parse_state(text).unwrap()
    }

    fn cached(world: &mut MemoryWorld, pos: BlockPos) -> PathType {
        let mut cache = std::mem::take(&mut world.context().path_cache);
        let t = cache.get_or_compute(world, pos);
        world.context().path_cache = cache;
        t
    }

    #[test]
    fn mix_matches_fastutil() {
        // HashCommon.mix(1) and mix(-1), computed by hand from the definition.
        let h: u64 = 0x9E37_79B9_7F4A_7C15;
        let h1 = h ^ (h >> 32);
        assert_eq!(mix(1), h1 ^ (h1 >> 16));
        assert_eq!(index(0), 0);
    }

    #[test]
    fn flag_two_invalidates_and_a_silent_write_goes_stale() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(3, 70, -9);
        world.put(BlockPos::new(3, 69, -9), state("stone"));
        assert_eq!(cached(&mut world, pos), PathType::Open);
        // A write with a client update (flag 2) invalidates the slot.
        assert!(world.set_block_default(pos, state("water"), UpdateFlags::CLIENTS));
        assert_eq!(world.context().path_cache.peek(pos), None);
        assert_eq!(cached(&mut world, pos), PathType::Water);
        // A write without flag 2 leaves the stale entry in place.
        assert!(world.set_block_default(pos, state("lava"), UpdateFlags::EMPTY));
        assert_eq!(cached(&mut world, pos), PathType::Water);
        world.put(pos, state("stone"));
        assert_eq!(cached(&mut world, pos), PathType::Water);
        // Invalidating another position that shares nothing leaves it too.
        invalidate(&mut world, BlockPos::new(4, 70, -9));
        assert_eq!(cached(&mut world, pos), PathType::Water);
        invalidate(&mut world, pos);
        assert_eq!(cached(&mut world, pos), PathType::Blocked);
    }

    #[test]
    fn colliding_positions_overwrite_each_other() {
        let mut world = MemoryWorld::new();
        let a = BlockPos::new(0, 64, 0);
        let slot = index(a.pack());
        let b = (1..100_000)
            .map(|x| BlockPos::new(x, 64, 0))
            .find(|p| index(p.pack()) == slot)
            .unwrap();
        world.put(b, state("stone"));
        assert_eq!(cached(&mut world, a), PathType::Open);
        assert_eq!(cached(&mut world, b), PathType::Blocked);
        assert_eq!(world.context().path_cache.peek(a), None);
        // Invalidating the evicted position does not touch the slot's new owner.
        invalidate(&mut world, a);
        assert_eq!(world.context().path_cache.peek(b), Some(PathType::Blocked));
    }

    #[test]
    fn unloaded_chunks_read_blocked() {
        let mut world = MemoryWorld::new();
        world.unload(plank_types::ChunkPos::new(10, 10));
        assert_eq!(
            cached(&mut world, BlockPos::new(165, 64, 165)),
            PathType::Blocked
        );
    }
}
