//! Block reads of one explosion pass that stay in the chunk section of the last read.
//!
//! A ray takes several steps through one section, and the rays of one explosion start in the
//! same one: asking the chunk map once per section instead of once per step is most of the
//! cost of a read.

use std::sync::Arc;

use plank_types::BlockPos;
use plank_world::Section;

use super::super::BlockWorld;

/// What the cached section holds.
enum Cached {
    /// The blocks of the section.
    Blocks(Arc<Section>),
    /// Air: an unloaded chunk, or a section outside the chunk's height.
    Air,
}

/// A one-section cache over [`BlockWorld::state`].
///
/// Drop it, or [`forget`](Reader::forget), before the world is written: it keeps the section
/// it read.
#[derive(Default)]
pub(super) struct Reader {
    /// The section's coordinates, whether it lies in the world's bounds, and its blocks.
    cached: Option<([i32; 3], bool, Cached)>,
}

fn section_of(pos: BlockPos) -> [i32; 3] {
    [pos.x >> 4, pos.y >> 4, pos.z >> 4]
}

/// The position inside its section.
#[allow(clippy::cast_sign_loss, reason = "`& 15` keeps 0..=15")]
fn local(value: i32) -> usize {
    (value & 15) as usize
}

fn block(section: &Section, pos: BlockPos) -> u16 {
    section.block(local(pos.x), local(pos.y), local(pos.z))
}

impl Reader {
    /// Drops the cached section.
    pub(super) fn forget(&mut self) {
        self.cached = None;
    }

    /// `world.state(pos)`.
    pub(super) fn state(&mut self, world: &dyn BlockWorld, pos: BlockPos) -> u16 {
        let key = section_of(pos);
        if let Some((at, _, cached)) = &self.cached
            && *at == key
        {
            return match cached {
                Cached::Blocks(section) => block(section, pos),
                Cached::Air => 0,
            };
        }
        self.fill(world, pos, key)
    }

    /// `world.in_world_bounds(pos).then(|| world.state(pos))`. The bounds are those of whole
    /// sections (the height and the horizontal limit are multiples of 16), so they are asked
    /// once per section.
    pub(super) fn state_in_bounds(&mut self, world: &dyn BlockWorld, pos: BlockPos) -> Option<u16> {
        let key = section_of(pos);
        if let Some((at, in_bounds, cached)) = &self.cached
            && *at == key
        {
            return in_bounds.then(|| match cached {
                Cached::Blocks(section) => block(section, pos),
                Cached::Air => 0,
            });
        }
        world
            .in_world_bounds(pos)
            .then(|| self.fill(world, pos, key))
    }

    /// Reads `pos` and caches its section, when the world's reads are those of its chunks.
    fn fill(&mut self, world: &dyn BlockWorld, pos: BlockPos, key: [i32; 3]) -> u16 {
        self.cached = None;
        if !world.state_reads_chunks() {
            return world.state(pos);
        }
        let cached = match world.chunk_at(pos.chunk()) {
            None => Cached::Air,
            // A debug level's blocks are not its sections'; a height that does not start on a
            // section boundary would not split where the cache key does.
            Some(chunk) if chunk.has_debug_blocks() || chunk.min_y() % 16 != 0 => {
                return world.state(pos);
            }
            Some(chunk) => usize::try_from((pos.y >> 4) - (chunk.min_y() >> 4))
                .ok()
                .and_then(|index| chunk.sections().get(index))
                .map_or(Cached::Air, |section| Cached::Blocks(Arc::clone(section))),
        };
        let state = match &cached {
            Cached::Blocks(section) => block(section, pos),
            Cached::Air => 0,
        };
        self.cached = Some((key, world.in_world_bounds(pos), cached));
        state
    }
}
