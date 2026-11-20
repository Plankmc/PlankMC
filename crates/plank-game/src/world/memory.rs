//! [`MemoryWorld`]: a [`BlockWorld`] over in-memory overworld chunks, for tests of the game
//! rules (this crate's and the application's).
//!
//! Every chunk is loaded (created empty on first write, when it also registers its tick
//! containers with the runners) unless [`MemoryWorld::unload`] marked it, and every loaded
//! chunk is block and entity ticking unless [`MemoryWorld::set_ticking`] says otherwise;
//! clients updates are recorded in order ([`MemoryWorld::changed`]); obstruction boxes and
//! container viewers are given by the test. [`MemoryWorld::step`] runs whole ticks of the M9
//! phases (design D38).

use std::collections::{HashMap, HashSet};

use plank_data::dimension::{DimensionType, dimension_type};
use plank_data::shapes::Aabb;
use plank_types::{BlockPos, ChunkPos};
use plank_world::{BlockEntity, BlockWrite, Chunk, LocalPos, ScheduledTicks};

use super::be_tickers::{self, Ticker};
use super::updater::NeighborUpdater;
use super::{BlockWorld, ContainerViewer, WorldContext, level};
use crate::blocks::{self, BlockBehaviour};

/// An in-memory world; see the module documentation.
#[derive(Debug)]
pub struct MemoryWorld {
    dimension: &'static DimensionType,
    chunks: HashMap<ChunkPos, Chunk>,
    unloaded: HashSet<ChunkPos>,
    not_ticking: HashSet<ChunkPos>,
    changed: Vec<BlockPos>,
    obstacles: Vec<Aabb>,
    viewers: Vec<ContainerViewer>,
    game_time: i64,
    context: WorldContext,
    behaviour: &'static dyn BlockBehaviour,
    ticker_dispatch: Option<fn(&mut dyn BlockWorld, Ticker)>,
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
            not_ticking: HashSet::new(),
            changed: Vec::new(),
            obstacles: Vec::new(),
            viewers: Vec::new(),
            game_time: 0,
            context: WorldContext::default(),
            behaviour,
            ticker_dispatch: None,
        }
    }

    /// Replaces the neighbour updater's cap (with a fresh updater).
    pub fn set_max_chained_updates(&mut self, max: i32) {
        self.context.updater = NeighborUpdater::new(max);
    }

    /// Sets the game time.
    pub fn set_game_time(&mut self, game_time: i64) {
        self.game_time = game_time;
    }

    /// Marks a chunk as not loaded: its blocks are dropped, its tick containers leave the
    /// runners, its tickers and live block entities go (like an unload at 5b).
    pub fn unload(&mut self, pos: ChunkPos) {
        self.chunks.remove(&pos);
        self.unloaded.insert(pos);
        let context = &mut self.context;
        context.block_ticks.unregister_chunk(pos);
        context.fluid_ticks.unregister_chunk(pos);
        context.tickers.unload_chunk(pos);
        context.block_entities.unload_chunk(pos);
    }

    /// Makes a loaded chunk block and entity ticking, or not: scheduled ticks, block events,
    /// tickers and (in [`MemoryWorld::step`]) random ticks skip a chunk that is not ticking.
    pub fn set_ticking(&mut self, pos: ChunkPos, ticking: bool) {
        if ticking {
            self.not_ticking.remove(&pos);
        } else {
            self.not_ticking.insert(pos);
        }
    }

    /// Replaces the chunk's scheduled ticks as if it had loaded them (saved ticks stay
    /// pending until [`MemoryWorld::unpack_ticks`]), creating the chunk, and registers them.
    pub fn load_ticks(&mut self, pos: ChunkPos, ticks: ScheduledTicks) {
        let origin = BlockPos::new(pos.min_block_x(), 0, pos.min_block_z());
        if self.chunk_mut(origin).is_none() {
            return;
        }
        if let Some(chunk) = self.chunks.get_mut(&pos) {
            *chunk.scheduled_ticks_mut() = ticks;
            let ticks = chunk.scheduled_ticks();
            self.context.block_ticks.register_chunk(pos, &ticks.blocks);
            self.context.fluid_ticks.register_chunk(pos, &ticks.fluids);
        }
    }

    /// Unpacks the chunk's saved ticks at the current game time and re-indexes it, as the
    /// application does the first time a chunk becomes block ticking (5b).
    pub fn unpack_ticks(&mut self, pos: ChunkPos) {
        let now = self.game_time;
        if let Some(chunk) = self.chunks.get_mut(&pos) {
            let ticks = chunk.scheduled_ticks_mut();
            ticks.blocks.unpack(now);
            ticks.fluids.unpack(now);
            self.context.block_ticks.register_chunk(pos, &ticks.blocks);
            self.context.fluid_ticks.register_chunk(pos, &ticks.fluids);
        }
    }

    /// Replaces the dispatch of the block-entity tickers in [`MemoryWorld::step`] (tests that
    /// observe the ticker phase).
    pub fn set_ticker_dispatch(&mut self, dispatch: fn(&mut dyn BlockWorld, Ticker)) {
        self.ticker_dispatch = Some(dispatch);
    }

    /// Adds a box that blocks building.
    pub fn add_obstacle(&mut self, aabb: Aabb) {
        self.obstacles.push(aabb);
    }

    /// Sets the players with a container menu open ([`BlockWorld::container_viewers`]).
    pub fn set_container_viewers(&mut self, viewers: Vec<ContainerViewer>) {
        self.viewers = viewers;
    }

    /// Runs `n` whole ticks (M9 design D38): game time + 1, then the scheduled ticks (5a), the
    /// random ticks over every created ticking chunk in chunk order (5c), the block events
    /// (6a′) and the block-entity tickers (6b′).
    pub fn step(&mut self, n: u32) {
        for _ in 0..n {
            self.game_time += 1;
            level::scheduled_ticks(self);
            let mut chunks: Vec<ChunkPos> = self
                .chunks
                .keys()
                .filter(|&pos| !self.not_ticking.contains(pos))
                .copied()
                .collect();
            chunks.sort_unstable();
            level::random_ticks(self, &chunks);
            level::block_events(self);
            match self.ticker_dispatch {
                Some(mut dispatch) => be_tickers::run_with(self, &mut dispatch),
                None => level::block_entities(self),
            }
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

    /// The chunk of `pos`, created (and registered with the tick runners) on first use;
    /// `None` when it is marked unloaded.
    fn chunk_mut(&mut self, pos: BlockPos) -> Option<&mut Chunk> {
        let chunk_pos = pos.chunk();
        if self.unloaded.contains(&chunk_pos) {
            return None;
        }
        if !self.chunks.contains_key(&chunk_pos) {
            let chunk = Chunk::empty(chunk_pos, self.dimension, 0);
            let ticks = chunk.scheduled_ticks();
            self.context
                .block_ticks
                .register_chunk(chunk_pos, &ticks.blocks);
            self.context
                .fluid_ticks
                .register_chunk(chunk_pos, &ticks.fluids);
            self.chunks.insert(chunk_pos, chunk);
        }
        self.chunks.get_mut(&chunk_pos)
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
        let kind = entity.kind;
        let chunk = self.chunk_mut(pos)?;
        let old = chunk
            .block_entities_mut()
            .insert(LocalPos::from_block(pos.x, pos.y, pos.z), entity);
        self.context.tickers.update(pos, kind);
        old
    }

    fn take_block_entity(&mut self, pos: BlockPos) -> Option<BlockEntity> {
        self.context.block_entities.invalidate(pos);
        self.context.tickers.remove(pos);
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
        !self.unloaded.contains(&pos) && !self.not_ticking.contains(&pos)
    }

    fn container_viewers(&self) -> &[ContainerViewer] {
        &self.viewers
    }
}

/// A scripted [`BlockBehaviour`] for the tick tests: it records the tick-time hook calls in
/// order and lets the test react to each one.
#[cfg(test)]
pub(crate) mod script {
    use std::sync::Mutex;

    use plank_types::BlockPos;

    use crate::blocks::BlockBehaviour;
    use crate::world::BlockWorld;
    use crate::world::random::SimpleRandom;

    /// One hook call.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Call {
        /// `tick` at the position.
        Tick(BlockPos),
        /// `fluid_tick` of the fluid at the position.
        FluidTick(BlockPos, u32),
        /// `random_tick` at the position.
        RandomTick(BlockPos),
        /// `trigger_event(b0, b1)` at the position.
        Event(BlockPos, i32, i32),
    }

    type Reaction = dyn Fn(&mut dyn BlockWorld, Call) -> bool + Send + Sync;

    /// The behaviour; `reaction` runs after each call is recorded and its result is
    /// `trigger_event`'s.
    pub(crate) struct Scripted {
        log: Mutex<Vec<Call>>,
        reaction: Box<Reaction>,
    }

    impl std::fmt::Debug for Scripted {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Scripted").finish_non_exhaustive()
        }
    }

    impl Scripted {
        /// A behaviour that lives for the rest of the test process.
        pub(crate) fn leak(
            reaction: impl Fn(&mut dyn BlockWorld, Call) -> bool + Send + Sync + 'static,
        ) -> &'static Self {
            Box::leak(Box::new(Self {
                log: Mutex::new(Vec::new()),
                reaction: Box::new(reaction),
            }))
        }

        /// The calls recorded so far, emptied.
        pub(crate) fn take(&self) -> Vec<Call> {
            std::mem::take(&mut *self.log.lock().unwrap())
        }

        fn record(&self, world: &mut dyn BlockWorld, call: Call) -> bool {
            self.log.lock().unwrap().push(call);
            (self.reaction)(world, call)
        }
    }

    impl BlockBehaviour for Scripted {
        fn tick(&self, world: &mut dyn BlockWorld, _: u16, pos: BlockPos) {
            self.record(world, Call::Tick(pos));
        }

        fn random_tick(
            &self,
            world: &mut dyn BlockWorld,
            _: u16,
            pos: BlockPos,
            _: &mut SimpleRandom,
        ) {
            self.record(world, Call::RandomTick(pos));
        }

        fn fluid_tick(&self, world: &mut dyn BlockWorld, pos: BlockPos, _: u16, fluid: u32) {
            self.record(world, Call::FluidTick(pos, fluid));
        }

        fn trigger_event(
            &self,
            world: &mut dyn BlockWorld,
            _: u16,
            pos: BlockPos,
            b0: i32,
            b1: i32,
        ) -> bool {
            self.record(world, Call::Event(pos, b0, b1))
        }
    }
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::default_state;

    use super::script::{Call, Scripted};
    use super::*;
    use crate::fluids;
    use crate::world::block_events::block_event;
    use crate::world::events::WorldEvent;
    use crate::world::ticks::{self, TickKind, TickPriority};

    fn state(name: &str) -> u16 {
        default_state(name).unwrap()
    }

    /// A level event `event` at `pos` whose data is `handling_tick` (0 or 1).
    fn marker(world: &mut dyn BlockWorld, event: i32, pos: BlockPos) {
        let data = i32::from(world.context_ref().handling_tick);
        world.context().events.push(WorldEvent::LevelEvent {
            event,
            pos,
            data,
            global: false,
            except: None,
        });
    }

    #[test]
    fn memory_step_runs_phases_in_order() {
        let block = BlockPos::new(1, 64, 1);
        let water = BlockPos::new(2, 64, 1);
        let note = BlockPos::new(3, 64, 1);
        let piston = BlockPos::new(4, 64, 1);
        let scripted = Scripted::leak(move |world, call| {
            match call {
                Call::Tick(pos) => {
                    marker(world, 1, pos);
                    block_event(world, note, state("minecraft:note_block"), 0, 0);
                }
                Call::FluidTick(pos, _) => marker(world, 2, pos),
                Call::RandomTick(pos) => marker(world, 3, pos),
                Call::Event(pos, ..) => marker(world, 5, pos),
            }
            true
        });
        let mut world = MemoryWorld::with_behaviour(scripted);
        world.put(block, state("minecraft:stone"));
        world.put(water, state("minecraft:water"));
        world.put(note, state("minecraft:note_block"));
        world.put(piston, state("minecraft:moving_piston"));
        // The section at Y 0..16 is all wheat: each random-tick draw there hits.
        let wheat = state("minecraft:wheat");
        for i in 0..4096 {
            world.put(BlockPos::new(i & 15, i >> 8, (i >> 4) & 15), wheat);
        }
        world.context().rules.random_tick_speed = 1;
        ticks::schedule_block_tick(&mut world, block, state("minecraft:stone"), 1);
        ticks::schedule_tick(
            &mut world,
            TickKind::Fluid,
            water,
            fluids::WATER,
            1,
            TickPriority::Normal,
        );
        let piston_kind = plank_data::registry::static_registry("minecraft:block_entity_type")
            .unwrap()
            .id_of("minecraft:piston")
            .unwrap();
        world.context().tickers.add(piston, piston_kind);
        world.set_ticker_dispatch(|world, ticker| marker(world, 4, ticker.pos));

        world.step(1);
        assert_eq!(world.game_time(), 1);
        let order: Vec<(i32, BlockPos, i32)> = world
            .context()
            .events
            .drain()
            .map(|event| match event {
                WorldEvent::LevelEvent {
                    event, pos, data, ..
                } => (event, pos, data),
                WorldEvent::BlockEvent { pos, .. } => (0, pos, -1),
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        let random_tick = order[2];
        assert_eq!((random_tick.0, random_tick.1.y >> 4), (3, 0));
        assert_eq!(
            order,
            [
                (1, block, 1),
                (2, water, 1),
                random_tick,
                (5, note, 1),
                (0, note, -1),
                (4, piston, 0)
            ]
        );
        assert!(!world.context_ref().handling_tick);

        // Nothing is due in the next step but one random tick and the ticker.
        world.step(1);
        let codes: Vec<i32> = world
            .context()
            .events
            .drain()
            .filter_map(|event| match event {
                WorldEvent::LevelEvent { event, .. } => Some(event),
                _ => None,
            })
            .collect();
        assert_eq!(codes, [3, 4]);
    }

    #[test]
    fn chunks_register_on_creation_and_leave_on_unload() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(40, 64, -40);
        world.put(pos, state("minecraft:stone"));
        let chunk = pos.chunk();
        assert!(world.context_ref().block_ticks.is_registered(chunk));
        assert!(world.context_ref().fluid_ticks.is_registered(chunk));
        world.set_ticking(chunk, false);
        assert!(!world.is_block_ticking(chunk));
        world.set_ticking(chunk, true);
        assert!(world.is_block_ticking(chunk));
        world.unload(chunk);
        assert!(!world.context_ref().block_ticks.is_registered(chunk));
        assert!(!world.is_block_ticking(chunk));
    }
}
