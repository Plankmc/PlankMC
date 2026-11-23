//! [`MemoryWorld`]: a [`BlockWorld`] over in-memory overworld chunks, for tests of the game
//! rules (this crate's and the application's).
//!
//! Every chunk is loaded (created empty on first write, when it also registers its tick
//! containers with the runners) unless [`MemoryWorld::unload`] marked it, and every loaded
//! chunk is block and entity ticking unless [`MemoryWorld::set_ticking`] says otherwise;
//! clients updates are recorded in order ([`MemoryWorld::changed`]); obstruction boxes,
//! container viewers and players are given by the test. [`MemoryWorld::step`] runs whole ticks
//! of the M9 phases (design D38) and the M10 entity phase (M10 design D8, D46).
//!
//! Players (M10 design D46): [`MemoryWorld::add_player`] files a player's facts, their proxy
//! in the entity index and a minimal [`LivingState`], so domain packages test the entity and
//! living rules tick by tick; the entity phase runs the players' `commonTick` part, then the
//! entities, then applies the entity outbox's player requests (`PlayerHurt`) through
//! [`crate::living::damage::hurt`].
//!
//! Light (M9b design D40): chunks start without light data, which reads as full sky light and
//! no block light ([`super::light`]); [`MemoryWorld::light_all`] lights every chunk with M8's
//! engine, and the setters write single levels. The environment, the biome of new chunks and
//! the sea level are set by the test too.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

use plank_data::dimension::{DimensionType, dimension_type};
use plank_data::shapes::Aabb;
use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_types::{BlockPos, ChunkPos};
use plank_world::light::{AreaChunk, LightArea, LightChunks, LightEngine, VanillaLightTable};
use plank_world::{
    BlockEntity, BlockWrite, Chunk, ChunkLight, ContainerKind, LightLayer, LightNibble, LocalPos,
    ScheduledTicks,
};

use super::be_tickers::{self, Ticker};
use super::updater::NeighborUpdater;
use super::{BlockWorld, ContainerViewer, Environment, PlayerFacts, WorldContext, level};
use crate::blocks::{self, BlockBehaviour};
use crate::entity::events::EntityEvent;
use crate::living::{Abilities, LivingCtx, LivingEvents, LivingState};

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
    players: Vec<PlayerFacts>,
    /// The living state and living outbox of each player added with
    /// [`MemoryWorld::add_player`], by entity id.
    living: BTreeMap<i32, (LivingState, LivingEvents)>,
    /// The biome new chunks are filled with.
    biome: u32,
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
            players: Vec::new(),
            living: BTreeMap::new(),
            biome: 0,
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

    /// Records that a chunk was saved ([`Chunk::mark_saved`]), so a test can see what makes it
    /// unsaved again.
    pub fn mark_saved(&mut self, pos: ChunkPos) {
        if let Some(chunk) = self.chunks.get_mut(&pos) {
            chunk.mark_saved();
        }
    }

    /// Sets the players in the level ([`BlockWorld::players`]).
    pub fn set_players(&mut self, players: Vec<PlayerFacts>) {
        self.players = players;
    }

    /// Adds a player (M10 design D46): their facts ([`BlockWorld::players`]), their proxy in
    /// the entity index and a fresh player [`LivingState`]. A player with the same entity id
    /// is replaced.
    pub fn add_player(&mut self, facts: PlayerFacts) {
        let id = facts.entity_id;
        self.players.retain(|player| player.entity_id != id);
        self.players.push(facts);
        self.context.entities.add_player(id, facts.bounding_box);
        self.living
            .insert(id, (LivingState::new_player(), LivingEvents::new()));
    }

    /// The living state of the player with entity id `id`.
    pub fn living(&self, id: i32) -> Option<&LivingState> {
        self.living.get(&id).map(|(state, _)| state)
    }

    /// The living state of the player with entity id `id`, mutable.
    pub fn living_mut(&mut self, id: i32) -> Option<&mut LivingState> {
        self.living.get_mut(&id).map(|(state, _)| state)
    }

    /// The living outbox of the player with entity id `id`, emptied.
    pub fn take_living_events(&mut self, id: i32) -> Vec<crate::living::LivingEvent> {
        self.living
            .get_mut(&id)
            .map_or_else(Vec::new, |(_, events)| events.take())
    }

    /// The entity phase (M10 design D8): the players' `commonTick` part, the entities, then
    /// the entity outbox's player requests in order (the other events stay queued).
    fn entity_phase(&mut self) {
        for (state, _) in self.living.values_mut() {
            crate::living::tick::common_tick(state);
        }
        level::entities(self);
        let events = self.context.events.entities.take();
        for event in events {
            match event {
                EntityEvent::PlayerHurt {
                    target,
                    source,
                    amount,
                } => {
                    if let Some((mut state, events)) = self.living.remove(&target) {
                        let mut ctx = MemoryLivingCtx {
                            world: self,
                            id: target,
                            events,
                        };
                        crate::living::damage::hurt(&mut state, &mut ctx, &source, amount);
                        let events = ctx.events;
                        self.living.insert(target, (state, events));
                    }
                }
                other => self.context.events.entities.push(other),
            }
        }
    }

    /// Replaces the level's environment snapshot ([`WorldContext::environment`]).
    pub fn set_environment(&mut self, environment: Environment) {
        self.context.environment = environment;
    }

    /// Sets the sea level ([`Environment::sea_level`]).
    pub fn set_sea_level(&mut self, sea_level: i32) {
        self.context.environment.sea_level = sea_level;
    }

    /// Fills every biome cell of the created chunks with `biome` (a `minecraft:worldgen/biome`
    /// id), and of the chunks created later.
    pub fn fill_biome(&mut self, biome: u32) {
        self.biome = biome;
        for chunk in self.chunks.values_mut() {
            for index in 0..chunk.sections().len() {
                // `section_mut` marks the heightmaps stale; they are primed again below.
                if let Some(section) = chunk.section_mut(index) {
                    for cell in 0..ContainerKind::Biomes.size() {
                        section.set_biome(cell & 3, cell >> 4, (cell >> 2) & 3, biome);
                    }
                }
            }
            chunk.prime_heightmaps(&plank_world::HeightmapKind::FINAL);
        }
    }

    /// Replaces the light of a chunk, creating it (test setup; the engine's emptiness maps
    /// are dropped).
    pub fn set_chunk_light(&mut self, pos: ChunkPos, light: ChunkLight) {
        let origin = BlockPos::new(pos.min_block_x(), 0, pos.min_block_z());
        if let Some(chunk) = self.chunk_mut(origin) {
            chunk.put_light(light);
        }
    }

    /// Writes one block light level, creating the chunk. A section without light data first
    /// gets the levels it read before (no block light), so only `pos` changes.
    pub fn set_block_light(&mut self, pos: BlockPos, level: u8) {
        self.write_light(pos, false, level);
    }

    /// Writes one sky light level, creating the chunk. A section without light data first
    /// gets the levels a chunk without light reads (full sky light), so only `pos` changes.
    pub fn set_sky_light(&mut self, pos: BlockPos, level: u8) {
        self.write_light(pos, true, level);
    }

    /// Sets the sky light of every light section of the created chunks to `level`.
    pub fn fill_sky_light(&mut self, level: u8) {
        for chunk in self.chunks.values_mut() {
            let light = chunk.light();
            let sky = vec![LightNibble::Init(LightLayer::filled(level)); light.len()];
            let lit = ChunkLight::new(light.origin(), sky, light.block().to_vec());
            chunk.put_light(lit);
        }
    }

    /// Lights every created chunk with M8's light engine (`light_chunk`), rows from the
    /// north-west, each with the chunks lit before it as neighbours.
    pub fn light_all(&mut self) {
        let mut positions: Vec<ChunkPos> = self.chunks.keys().copied().collect();
        positions.sort_by_key(|pos| (pos.z, pos.x));
        let mut source = LitSource {
            chunks: &mut self.chunks,
            lit: HashSet::new(),
            current: None,
        };
        let mut engine = LightEngine::new();
        for pos in positions {
            source.current = Some(pos);
            let mut area = LightArea::gather(&mut source, pos, self.dimension);
            engine.light_chunk(&mut area, &VanillaLightTable);
            area.scatter(&mut source);
            source.lit.insert(pos);
        }
    }

    fn write_light(&mut self, pos: BlockPos, sky: bool, level: u8) {
        let Some(chunk) = self.chunk_mut(pos) else {
            return;
        };
        let light = chunk.light();
        let Some(index) = usize::try_from((pos.y >> 4) - (chunk.min_section_y() - 1))
            .ok()
            .filter(|&index| index < light.len())
        else {
            return;
        };
        let (mut sky_nibbles, mut block_nibbles) = (light.sky().to_vec(), light.block().to_vec());
        let (nibbles, unlit) = if sky {
            (&mut sky_nibbles, 15)
        } else {
            (&mut block_nibbles, 0)
        };
        let nibble = &mut nibbles[index];
        if nibble.layer().is_none() {
            *nibble = LightNibble::Init(LightLayer::filled(unlit));
        }
        // Masked to 0..4096.
        #[allow(clippy::cast_sign_loss)]
        let local = ((pos.x & 15) | ((pos.z & 15) << 4) | ((pos.y & 15) << 8)) as usize;
        nibble.set_level(local, level);
        let lit = ChunkLight::new(light.origin(), sky_nibbles, block_nibbles);
        chunk.put_light(lit);
    }

    /// Runs `n` whole ticks (M9 design D38): game time + 1, then the scheduled ticks (5a), the
    /// random ticks over every created ticking chunk in chunk order (5c), the block events
    /// (6a′), the entity phase (6b, M10 design D8) and the block-entity tickers (6b′).
    pub fn step(&mut self, n: u32) {
        for _ in 0..n {
            self.game_time += 1;
            // The activation range's server tick (the application's tick count).
            let server_tick = self.context.entities.activation.server_tick() + 1;
            self.context
                .entities
                .activation
                .set_server_tick(server_tick);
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
            self.entity_phase();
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
            let chunk = Chunk::empty(chunk_pos, self.dimension, self.biome);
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

/// The [`LivingCtx`] of a [`MemoryWorld`] player: empty equipment, no abilities.
struct MemoryLivingCtx<'a> {
    world: &'a mut MemoryWorld,
    id: i32,
    events: LivingEvents,
}

impl LivingCtx for MemoryLivingCtx<'_> {
    fn entity_id(&self) -> i32 {
        self.id
    }

    fn world(&mut self) -> &mut dyn BlockWorld {
        self.world
    }

    fn equipment(&self, slot: EquipmentSlot) -> &ItemStack {
        static EMPTY: OnceLock<ItemStack> = OnceLock::new();
        let _ = slot;
        EMPTY.get_or_init(|| ItemStack::EMPTY)
    }

    fn abilities(&self) -> Abilities {
        Abilities::default()
    }

    fn events(&mut self) -> &mut LivingEvents {
        &mut self.events
    }
}

/// The created chunks as the light engine's working set: the chunk being lit and the chunks
/// lit before it.
struct LitSource<'a> {
    chunks: &'a mut HashMap<ChunkPos, Chunk>,
    lit: HashSet<ChunkPos>,
    current: Option<ChunkPos>,
}

impl LightChunks for LitSource<'_> {
    fn take_chunk(&mut self, pos: ChunkPos) -> Option<AreaChunk> {
        if self.current != Some(pos) && !self.lit.contains(&pos) {
            return None;
        }
        let chunk = self.chunks.get_mut(&pos)?;
        Some(AreaChunk::new(
            chunk.sections().to_vec(),
            chunk.take_light(),
        ))
    }

    fn put_chunk(&mut self, pos: ChunkPos, chunk: AreaChunk) {
        if let Some(stored) = self.chunks.get_mut(&pos) {
            stored.put_light(chunk.light);
        }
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

    fn block_entity_quiet_mut(&mut self, pos: BlockPos) -> Option<&mut BlockEntity> {
        let chunk = self.chunks.get_mut(&pos.chunk())?;
        let local = LocalPos::from_block(pos.x, pos.y, pos.z);
        chunk.block_entities().get(local)?;
        chunk.block_entities_quiet_mut().get_mut(local)
    }

    fn put_block_entity(&mut self, pos: BlockPos, entity: BlockEntity) -> Option<BlockEntity> {
        self.context.block_entities.invalidate(pos);
        let kind = entity.kind;
        let state = self.state(pos);
        let chunk = self.chunk_mut(pos)?;
        let old = chunk
            .block_entities_mut()
            .insert(LocalPos::from_block(pos.x, pos.y, pos.z), entity);
        let context = &mut self.context;
        context
            .tickers
            .update(pos, kind, state, &context.environment);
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

    fn players(&self) -> &[PlayerFacts] {
        &self.players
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

    /// M10 W0 (design D46): a player is filed in the index with a living state, and the entity
    /// phase consumes the player requests of the entity outbox (the stub pipeline hurts
    /// nobody) while other entity events stay queued.
    #[test]
    fn players_are_filed_and_the_entity_phase_consumes_requests() {
        use crate::entity::index::IndexEntry;
        use crate::living::damage::DamageSource;
        use plank_types::Vec3;

        let mut world = MemoryWorld::new();
        world.add_player(PlayerFacts::standing(7, Vec3::new(0.5, 64.0, 0.5)));
        assert_eq!(world.players().len(), 1);
        assert!(world.living(7).is_some());
        let around = [0.0, 64.0, 0.0, 1.0, 65.0, 1.0];
        let found = world.context_ref().entities.query(&around, |_| true);
        assert_eq!(found, [IndexEntry::Player(7)]);
        let entities = &mut world.context().events.entities;
        entities.push(EntityEvent::PlayerHurt {
            target: 7,
            source: DamageSource::of("minecraft:generic"),
            amount: 2.0,
        });
        entities.push(EntityEvent::Spawned { id: 9 });
        world.step(1);
        assert_eq!(
            world.context_ref().events.entities.events(),
            [EntityEvent::Spawned { id: 9 }]
        );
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
