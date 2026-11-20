//! [`MemoryWorld`]: a [`BlockWorld`] over in-memory overworld chunks, for tests of the game
//! rules (this crate's and the application's).
//!
//! Every chunk is loaded (created empty on first write) unless [`MemoryWorld::unload`] marked
//! it, and every loaded chunk is block and entity ticking; clients updates are recorded in
//! order ([`MemoryWorld::changed`]); obstruction boxes and container viewers are given by the
//! test. [`MemoryWorld::step`] runs whole ticks of the M9 phases (design D38).

use std::collections::{HashMap, HashSet};

use plank_data::dimension::{DimensionType, dimension_type};
use plank_data::shapes::Aabb;
use plank_types::{BlockPos, ChunkPos};
use plank_world::{BlockEntity, BlockWrite, Chunk, LocalPos, ScheduledTicks};

use super::{BlockWorld, ContainerViewer, WorldContext, level};
use crate::blocks::{self, BlockBehaviour};

/// An in-memory world; see the module documentation.
#[derive(Debug)]
pub struct MemoryWorld {
    dimension: &'static DimensionType,
    chunks: HashMap<ChunkPos, Chunk>,
    unloaded: HashSet<ChunkPos>,
    changed: Vec<BlockPos>,
    obstacles: Vec<Aabb>,
    viewers: Vec<ContainerViewer>,
    game_time: i64,
    context: WorldContext,
    behaviour: &'static dyn BlockBehaviour,
}

impl Default for MemoryWorld {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryWorld {
    /// An empty overworld with [`blocks::vanilla`] behaviour.
    pub fn new() -> Self {
        Self::with_behaviour(blocks::vanilla())
    }

    /// An empty overworld with the given behaviour.
    pub fn with_behaviour(behaviour: &'static dyn BlockBehaviour) -> Self {
        Self {
            dimension: dimension_type("minecraft:overworld")
                .unwrap_or_else(|| panic!("generated data has no overworld")),
            chunks: HashMap::new(),
            unloaded: HashSet::new(),
            changed: Vec::new(),
            obstacles: Vec::new(),
            viewers: Vec::new(),
            game_time: 0,
            context: WorldContext::default(),
            behaviour,
        }
    }

    /// Replaces the neighbour updater's cap (with a fresh context).
    pub fn set_max_chained_updates(&mut self, max: i32) {
        self.context = WorldContext::new(max, 0);
    }

    /// Sets the game time.
    pub fn set_game_time(&mut self, game_time: i64) {
        self.game_time = game_time;
    }

    /// Marks a chunk as not loaded (its blocks are dropped).
    pub fn unload(&mut self, pos: ChunkPos) {
        self.chunks.remove(&pos);
        self.unloaded.insert(pos);
    }

    /// Adds a box that blocks building.
    pub fn add_obstacle(&mut self, aabb: Aabb) {
        self.obstacles.push(aabb);
    }

    /// Sets the players with a container menu open ([`BlockWorld::container_viewers`]).
    pub fn set_container_viewers(&mut self, viewers: Vec<ContainerViewer>) {
        self.viewers = viewers;
    }

    /// Runs `n` whole ticks (M9 design D38): game time + 1, then the scheduled ticks, the
    /// random ticks over every created chunk (in chunk order), the block events and the
    /// block-entity tickers, like the server's phases 5a, 5c, 6a′ and 6b′.
    pub fn step(&mut self, n: u32) {
        for _ in 0..n {
            self.game_time += 1;
            level::scheduled_ticks(self);
            let mut chunks: Vec<ChunkPos> = self.chunks.keys().copied().collect();
            chunks.sort_unstable();
            level::random_ticks(self, &chunks);
            level::block_events(self);
            level::block_entities(self);
        }
    }

    /// Writes a state with no side effect at all (test setup).
    pub fn put(&mut self, pos: BlockPos, state: u16) {
        if let Some(chunk) = self.chunk_mut(pos) {
            chunk.set_block(local(pos.x), pos.y, local(pos.z), state);
        }
    }

    /// Positions queued for clients, in order (duplicates kept).
    pub fn changed(&self) -> &[BlockPos] {
        &self.changed
    }

    /// The chunk at `pos`, if it was created.
    pub fn chunk(&self, pos: ChunkPos) -> Option<&Chunk> {
        self.chunks.get(&pos)
    }

    fn chunk_mut(&mut self, pos: BlockPos) -> Option<&mut Chunk> {
        let chunk_pos = pos.chunk();
        if self.unloaded.contains(&chunk_pos) {
            return None;
        }
        let dimension = self.dimension;
        Some(
            self.chunks
                .entry(chunk_pos)
                .or_insert_with(|| Chunk::empty(chunk_pos, dimension, 0)),
        )
    }
}

fn local(coord: i32) -> usize {
    // `& 15` keeps 0..=15.
    #[allow(clippy::cast_sign_loss)]
    let local = (coord & 15) as usize;
    local
}

impl BlockWorld for MemoryWorld {
    fn as_dyn(&self) -> &dyn BlockWorld {
        self
    }

    fn as_dyn_mut(&mut self) -> &mut dyn BlockWorld {
        self
    }

    fn min_y(&self) -> i32 {
        self.dimension.min_y
    }

    fn height(&self) -> i32 {
        self.dimension.height
    }

    fn is_loaded(&self, pos: BlockPos) -> bool {
        !self.unloaded.contains(&pos.chunk())
    }

    fn state(&self, pos: BlockPos) -> u16 {
        self.chunks
            .get(&pos.chunk())
            .map_or(0, |c| c.block(local(pos.x), pos.y, local(pos.z)))
    }

    fn write_state(&mut self, pos: BlockPos, state: u16) -> Option<BlockWrite> {
        self.chunk_mut(pos)?
            .set_block_state(local(pos.x), pos.y, local(pos.z), state)
    }

    fn block_entity(&self, pos: BlockPos) -> Option<&BlockEntity> {
        self.chunks
            .get(&pos.chunk())?
            .block_entities()
            .get(LocalPos::from_block(pos.x, pos.y, pos.z))
    }

    fn block_entity_mut(&mut self, pos: BlockPos) -> Option<&mut BlockEntity> {
        self.context.block_entities.invalidate(pos);
        self.chunks
            .get_mut(&pos.chunk())?
            .block_entities_mut()
            .get_mut(LocalPos::from_block(pos.x, pos.y, pos.z))
    }

    fn put_block_entity(&mut self, pos: BlockPos, entity: BlockEntity) -> Option<BlockEntity> {
        self.context.block_entities.invalidate(pos);
        self.chunk_mut(pos)?
            .block_entities_mut()
            .insert(LocalPos::from_block(pos.x, pos.y, pos.z), entity)
    }

    fn take_block_entity(&mut self, pos: BlockPos) -> Option<BlockEntity> {
        self.context.block_entities.invalidate(pos);
        self.chunks
            .get_mut(&pos.chunk())?
            .block_entities_mut()
            .remove(LocalPos::from_block(pos.x, pos.y, pos.z))
    }

    fn block_changed(&mut self, pos: BlockPos) {
        self.changed.push(pos);
    }

    fn obstructing(&self, aabb: &Aabb) -> bool {
        self.obstacles
            .iter()
            .any(|o| (0..3).all(|axis| o[axis] < aabb[axis + 3] && aabb[axis] < o[axis + 3]))
    }

    fn ticks(&self, pos: BlockPos) -> Option<&ScheduledTicks> {
        static EMPTY: std::sync::OnceLock<ScheduledTicks> = std::sync::OnceLock::new();
        if self.unloaded.contains(&pos.chunk()) {
            return None;
        }
        Some(self.chunks.get(&pos.chunk()).map_or_else(
            || EMPTY.get_or_init(ScheduledTicks::new),
            Chunk::scheduled_ticks,
        ))
    }

    fn ticks_mut(&mut self, pos: BlockPos) -> Option<&mut ScheduledTicks> {
        Some(self.chunk_mut(pos)?.scheduled_ticks_mut())
    }

    fn game_time(&self) -> i64 {
        self.game_time
    }

    fn context(&mut self) -> &mut WorldContext {
        &mut self.context
    }

    fn context_ref(&self) -> &WorldContext {
        &self.context
    }

    fn behaviour(&self) -> &'static dyn BlockBehaviour {
        self.behaviour
    }

    fn chunk_at(&self, pos: ChunkPos) -> Option<&Chunk> {
        self.chunks.get(&pos)
    }

    fn is_block_ticking(&self, pos: ChunkPos) -> bool {
        !self.unloaded.contains(&pos)
    }

    fn container_viewers(&self) -> &[ContainerViewer] {
        &self.viewers
    }
}
