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
//! M10b (design B9): the players live in a [`MemoryPlayers`], the domain tests' implementation
//! of the entity phase's [`PlayerPort`]: facts, a [`LivingState`], a motion and a rotation each;
//! its hurts run the damage pipeline at once and its changes apply at once. After the entity
//! phase the players' facts (a pearl's teleport) are written back to [`BlockWorld::players`]
//! and the index.
//!
//! Light (M9b design D40): chunks start without light data, which reads as full sky light and
//! no block light ([`super::light`]); [`MemoryWorld::light_all`] lights every chunk with M8's
//! engine, and the setters write single levels. The environment, the biome of new chunks and
//! the sea level are set by the test too.
//!
//! M11a (design §2): [`MemoryWorld::add_mob`] creates and adds a mob, and
//! [`MemoryWorld::seed_randoms`] seeds the level's three randoms.

use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;

use rustc_hash::{FxHashMap, FxHashSet};

use plank_data::dimension::{DimensionType, dimension_type};
use plank_data::shapes::Aabb;
use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_types::{BlockPos, ChunkPos, GameMode, SectionPos, Vec3};
use plank_world::light::{AreaChunk, LightArea, LightChunks, LightEngine, VanillaLightTable};
use plank_world::{
    BlockEntity, BlockWrite, Chunk, ChunkLight, LightLayer, LightNibble, LocalPos, ScheduledTicks,
};

use super::be_tickers::{self, Ticker};
use super::updater::NeighborUpdater;
use super::{BlockWorld, ContainerViewer, Environment, PlayerFacts, WorldContext, level};
use crate::blocks::{self, BlockBehaviour};
use crate::entity::EntityRef;
use crate::entity::events::EntityEvent;
use crate::entity::players::{HitKnockback, PlayerChange, PlayerHit, PlayerLiving, PlayerPort};
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::living::{Abilities, LivingCtx, LivingEvents, LivingState, SourceEntity};

/// One game event a [`MemoryWorld`] received (M11c2 GX tests): what a recording listener saw.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GameEventPost {
    /// The event.
    pub event: super::game_event::GameEvent,
    /// Where it was posted (the block centre for block emitters).
    pub origin: Vec3,
    /// Its context.
    pub context: super::game_event::GameEventContext,
}

/// An in-memory world; see the module documentation.
#[derive(Debug)]
pub struct MemoryWorld {
    dimension: &'static DimensionType,
    chunks: FxHashMap<ChunkPos, Chunk>,
    unloaded: FxHashSet<ChunkPos>,
    not_ticking: FxHashSet<ChunkPos>,
    /// Lockstep test mode: the size of the list Paper shuffles with the level random in
    /// `ServerChunkCache.tickChunks` every tick (`Util.shuffle` of the spawning chunks, even
    /// with `spawn_mobs` off); 0 draws nothing. See [`MemoryWorld::seed_lockstep`].
    spawning_chunk_shuffle: u32,
    changed: Vec<BlockPos>,
    obstacles: Vec<Aabb>,
    viewers: Vec<ContainerViewer>,
    players: Vec<PlayerFacts>,
    /// The players added with [`MemoryWorld::add_player`] (M10b: the entity phase's port).
    ports: MemoryPlayers,
    /// The biome new chunks are filled with.
    biome: u32,
    game_time: i64,
    context: WorldContext,
    behaviour: &'static dyn BlockBehaviour,
    ticker_dispatch: Option<fn(&mut dyn BlockWorld, Ticker)>,
    /// The point-of-interest index a test installs (M11e BJ, BR and BA), created on first
    /// use by [`MemoryWorld::poi_mut`].
    poi: Option<crate::village::poi::PoiManager>,
    /// The raids saved data a test installs (M11e RV), absent by default; the transient
    /// runtimes live in the world context ([`WorldContext::raids`]).
    raids: Option<crate::village::raid_store::RaidsStore>,
    /// Whether the raids were handed over for a raid tick and not yet given back.
    raids_taken: bool,
    /// Whether the raids asked to be saved ([`MemoryWorld::raids_dirty`]).
    raids_dirty: bool,
    /// Game event deliveries routed to this world (M11c2 GE tests).
    game_event_deliveries: Vec<super::game_event::Delivery>,
    /// The game events posted to this world, for the emitters' tests (M11c2 GX).
    game_event_records: Vec<GameEventPost>,
    /// The moment of each of those posts ([`MemoryWorld::game_event_moments`]).
    game_event_moments: Vec<(u16, usize)>,
    /// The world border tests set with [`MemoryWorld::set_border`]; vanilla's default
    /// (largest size, centred on the origin) otherwise.
    border: super::border::WorldBorder,
    /// The exploration-map seam a test installed ([`MemoryWorld::set_exploration_maps`]).
    exploration_maps: Option<Box<dyn crate::exploration::ExplorationMaps>>,
    /// The nearest eye-located structure a test plants for an ender-eye throw
    /// (`find_nearest_eye_structure`); `None` by default, as a level without one.
    eye_structure: Option<BlockPos>,
    /// The nearest dolphin-located structure a test plants for a fed dolphin.
    dolphin_structure: Option<BlockPos>,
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
        // In this crate's tests the in-memory world is the fixture every game-rules test
        // starts from, so the jar's registry data is installed here, once, before the
        // dimension type is read. Production builds compile the hook out.
        #[cfg(test)]
        plank_mojang::testing::install_registries().expect("official server jar");
        Self {
            dimension: dimension_type("minecraft:overworld")
                .unwrap_or_else(|| panic!("generated data has no overworld")),
            chunks: FxHashMap::default(),
            unloaded: FxHashSet::default(),
            not_ticking: FxHashSet::default(),
            spawning_chunk_shuffle: 0,
            changed: Vec::new(),
            obstacles: Vec::new(),
            viewers: Vec::new(),
            players: Vec::new(),
            ports: MemoryPlayers::new(),
            biome: 0,
            game_time: 0,
            context: WorldContext::default(),
            behaviour,
            ticker_dispatch: None,
            poi: None,
            raids: None,
            raids_taken: false,
            raids_dirty: false,
            game_event_deliveries: Vec::new(),
            game_event_records: Vec::new(),
            game_event_moments: Vec::new(),
            border: super::border::WorldBorder::new(),
            exploration_maps: None,
            eye_structure: None,
            dolphin_structure: None,
        }
    }

    /// Sets the world border (tests of border collisions);
    /// [`WorldBorder::new`](super::border::WorldBorder::new) is the vanilla default.
    pub fn set_border(&mut self, border: super::border::WorldBorder) {
        self.border = border;
    }

    /// Installs the exploration-map seam (and its map-store answers) for a test.
    pub fn set_exploration_maps(&mut self, maps: Box<dyn crate::exploration::ExplorationMaps>) {
        self.exploration_maps = Some(maps);
    }

    /// Plants (or clears) the nearest eye-located structure `find_nearest_eye_structure`
    /// answers with, for ender-eye throw tests.
    pub fn set_eye_structure(&mut self, pos: Option<BlockPos>) {
        self.eye_structure = pos;
    }

    /// Plants (or clears) the structure `find_nearest_dolphin_structure` answers with.
    pub fn set_dolphin_structure(&mut self, pos: Option<BlockPos>) {
        self.dolphin_structure = pos;
    }

    /// The points of interest, if a test created them ([`MemoryWorld::poi_mut`]).
    pub fn poi(&self) -> Option<&crate::village::poi::PoiManager> {
        self.poi.as_ref()
    }

    /// The points of interest, created empty on first use.
    pub fn poi_mut(&mut self) -> &mut crate::village::poi::PoiManager {
        self.poi
            .get_or_insert_with(crate::village::poi::PoiManager::new)
    }

    /// The raids saved data, if a test installed it ([`MemoryWorld::set_raids`]).
    pub fn raids(&self) -> Option<&crate::village::raid_store::RaidsStore> {
        self.raids.as_ref()
    }

    /// The raids saved data, for change.
    pub fn raids_mut(&mut self) -> Option<&mut crate::village::raid_store::RaidsStore> {
        self.raids.as_mut()
    }

    /// Whether the raids marked themselves dirty (their saved data must be written).
    pub fn raids_dirty(&self) -> bool {
        self.raids_dirty
    }

    /// Installs the raids saved data (the transient runtimes stay in the world context).
    pub fn set_raids(&mut self, raids: crate::village::raid_store::RaidsStore) {
        self.raids = Some(raids);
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
        context
            .gateway_cooldowns
            .retain(|gateway, _| gateway.chunk() != pos);
        context.game_events.unregister_block_entities_in(pos);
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
    /// the entity index and a fresh player [`LivingState`] (M10b: a [`MemoryPlayer`] of the
    /// port, UUID = the entity id). A player with the same entity id is replaced.
    pub fn add_player(&mut self, facts: PlayerFacts) {
        let id = facts.entity_id;
        self.players.retain(|player| player.entity_id != id);
        self.players.push(facts);
        self.context.entities.add_player(id, facts.bounding_box);
        self.ports.add(facts);
    }

    /// The living state of the player with entity id `id`.
    pub fn living(&self, id: i32) -> Option<&LivingState> {
        self.ports.get(id).map(|player| &player.state)
    }

    /// The living state of the player with entity id `id`, mutable.
    pub fn living_mut(&mut self, id: i32) -> Option<&mut LivingState> {
        self.ports.get_mut(id).map(|player| &mut player.state)
    }

    /// The living outbox of the player with entity id `id`, emptied.
    pub fn take_living_events(&mut self, id: i32) -> Vec<crate::living::LivingEvent> {
        self.ports
            .get_mut(id)
            .map_or_else(Vec::new, |player| player.events.take())
    }

    /// Creates a mob of type `type_name` (e.g. `minecraft:zombie`) at `pos` with its
    /// constructor (M11a design §2: `mob::spawn::create`) and adds it
    /// (`add_fresh_entity`); returns its entity id. Panics on an unknown type.
    pub fn add_mob(&mut self, type_name: &str, pos: Vec3) -> i32 {
        let type_id = crate::entity::types::type_id(type_name)
            .unwrap_or_else(|| panic!("unknown entity type {type_name}"));
        let entity = crate::entity::mob::spawn::create(self, type_id, pos);
        crate::entity::add_fresh_entity(self, entity)
    }

    /// Seeds the level's three randoms (M11a design D5): the entity random `E`, the level
    /// random `L` and the brains' shuffle random `G`.
    pub fn seed_randoms(&mut self, entity: i64, level: i64, shuffle: i64) {
        self.context.entity_random =
            crate::util::java_random::JavaRandom::new(entity).with_float_double();
        self.context.random = crate::loot::random::LegacyRandom::new(level).with_float_double();
        self.context.shuffle_random = crate::util::java_random::JavaRandom::new(shuffle);
    }

    /// The lockstep test mode's seeding (ADR 0029): the entity random and the level random both
    /// start at `seed`, as the reference plugin reseeds them, with Paper's `nextDouble`
    /// precision on the entity random; the random-tick random too.
    ///
    /// Paper shuffles its spawning chunks with the level random on every tick (the chunk system
    /// here has no such list, ADR 0029): `spawning_chunks` is the list's size on the reference
    /// (`n - 1` draws per tick, between the scheduled ticks and the random ticks).
    pub fn seed_lockstep(&mut self, seed: i64, spawning_chunks: u32) {
        self.spawning_chunk_shuffle = spawning_chunks;
        self.context.seed_lockstep(seed);
    }

    /// Adds a point of interest at `pos` (the villager POI sensor and behavior tests).
    pub fn add_poi(&mut self, pos: BlockPos, kind: crate::village::poi::PoiKind) {
        self.poi_mut().add(pos, kind);
    }

    /// Installs the level's point-of-interest index (M11e BR tests).
    pub fn set_poi_manager(&mut self, poi: crate::village::poi::PoiManager) {
        self.poi = Some(poi);
    }

    /// The players of the port (M10b B9).
    pub fn memory_players(&self) -> &MemoryPlayers {
        &self.ports
    }

    /// The players of the port, mutable (a test sets a motion, a rotation, gliding).
    pub fn memory_players_mut(&mut self) -> &mut MemoryPlayers {
        &mut self.ports
    }

    /// The entity phase (M10 design D8): the players' `commonTick` part, the entities with the
    /// players' port (M10b B9), then the entity outbox's player requests in order (the other
    /// events stay queued); the players' facts are written back.
    fn entity_phase(&mut self) {
        let mut players = std::mem::take(&mut self.ports);
        for player in players.players.values_mut() {
            crate::living::tick::common_tick(&mut player.state);
        }
        level::entities(self, &mut players);
        let events = self.context.events.entities.take();
        for event in events {
            match event {
                EntityEvent::PlayerHurt {
                    target,
                    source,
                    amount,
                } => {
                    players.hurt_with(self, target, &source, amount, HitKnockback::FromSource);
                }
                EntityEvent::PlayerEffect { target, effect } => {
                    players.apply(
                        self,
                        target,
                        PlayerChange::AddEffect {
                            effect,
                            source: None,
                        },
                    );
                }
                other => self.context.events.entities.push(other),
            }
        }
        self.ports = players;
        self.write_back_players();
    }

    /// The port's facts back into [`BlockWorld::players`] and the index (a teleport).
    fn write_back_players(&mut self) {
        for player in self.ports.players.values() {
            let id = player.facts.entity_id;
            if let Some(facts) = self.players.iter_mut().find(|f| f.entity_id == id)
                && *facts != player.facts
            {
                *facts = player.facts;
                self.context
                    .entities
                    .move_player(id, player.facts.bounding_box);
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

    /// Fills every biome entry of the created chunks with `biome` (a `minecraft:worldgen/biome`
    /// id), and of the chunks created later: the 64 cells of a noise container or the 4096
    /// blocks of a 26.4 section.
    pub fn fill_biome(&mut self, biome: u32) {
        self.biome = biome;
        for chunk in self.chunks.values_mut() {
            for index in 0..chunk.sections().len() {
                // `section_mut` marks the heightmaps stale; they are primed again below.
                if let Some(section) = chunk.section_mut(index) {
                    section.fill_biome(biome);
                }
            }
            chunk.prime_heightmaps(&plank_world::HeightmapKind::FINAL);
        }
    }

    /// Puts `chunk` at its position, replacing any chunk there (test setup), and registers
    /// its scheduled ticks like a chunk created on first use.
    pub fn insert_chunk(&mut self, chunk: Chunk) {
        let pos = chunk.pos();
        let ticks = chunk.scheduled_ticks();
        self.context.block_ticks.register_chunk(pos, &ticks.blocks);
        self.context.fluid_ticks.register_chunk(pos, &ticks.fluids);
        self.chunks.insert(pos, chunk);
    }

    /// Sets the biome of the block at `pos`, the chunk created on first use (test setup):
    /// a block entry of a 26.4 section, a cell of a noise one.
    pub fn set_biome(&mut self, pos: BlockPos, biome: u32) {
        if let Some(chunk) = self.chunk_mut(pos) {
            let offset = i64::from(pos.y) - i64::from(chunk.min_y());
            let Ok(offset) = usize::try_from(offset) else {
                return;
            };
            if offset >= chunk.height() {
                return;
            }
            if let Some(section) = chunk.section_mut(offset >> 4) {
                section.set_biome(
                    usize::try_from(pos.x & 15).unwrap_or(0),
                    offset & 15,
                    usize::try_from(pos.z & 15).unwrap_or(0),
                    biome,
                );
            }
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
            // `Util.shuffle(spawningChunks, level.getRandom())`: Fisher-Yates from the end.
            for bound in (2..=self.spawning_chunk_shuffle).rev() {
                let bound = i32::try_from(bound).unwrap_or(i32::MAX);
                crate::loot::random::RandomSource::next_int_bounded(
                    &mut self.context.random,
                    bound,
                );
            }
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
            // `ServerTickEndEvent`: the hooks may read the finished tick.
            let hooks = self.context.hooks.clone();
            let scope = self.context.hook_scope();
            hooks.tick_end(
                scope,
                &crate::hooks::TickEnd {
                    game_time: self.game_time,
                    world: &*self,
                },
            );
        }
    }

    /// Writes a state with no side effect at all (test setup).
    pub fn put(&mut self, pos: BlockPos, state: u16) {
        if let Some(chunk) = self.chunk_mut(pos) {
            chunk.set_block(local(pos.x), pos.y, local(pos.z), state);
        }
    }

    /// Installs the saved structure metadata of the chunk containing `pos` (test setup).
    pub fn put_structures(&mut self, pos: BlockPos, structures: plank_nbt::Compound) {
        if let Some(chunk) = self.chunk_mut(pos) {
            chunk.set_structures(structures);
        }
    }

    /// Positions queued for clients, in order (duplicates kept).
    pub fn changed(&self) -> &[BlockPos] {
        &self.changed
    }

    /// Game event deliveries routed to this world, in order (M11c2 GE tests).
    pub fn game_event_deliveries(&self) -> &[super::game_event::Delivery] {
        &self.game_event_deliveries
    }

    /// Registers a listener at `pos` with `range` blocks, so posted game events are recorded
    /// in this world (M11c2 GX tests). The dimension is the world's.
    pub fn listen(&mut self, pos: BlockPos, range: i32) {
        self.context
            .game_events
            .register(super::game_event::ListenerEntry::block_entity(
                self.context.environment.dimension,
                pos,
                range,
                super::game_event::DeliveryMode::Unspecified,
            ));
    }

    /// The game events posted to this world so far (M11c2 GX tests).
    pub fn game_events(&self) -> &[GameEventPost] {
        &self.game_event_records
    }

    /// When each of [`MemoryWorld::game_events`] arrived: the block state at its origin and the
    /// number of world events pushed by then, for tests of an emitter's order.
    pub fn game_event_moments(&self) -> &[(u16, usize)] {
        &self.game_event_moments
    }

    /// The game events posted since the last call, cleared (M11c2 GX tests).
    pub fn take_game_events(&mut self) -> Vec<GameEventPost> {
        self.game_event_moments.clear();
        std::mem::take(&mut self.game_event_records)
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

/// One player of [`MemoryPlayers`] (M10b B9).
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryPlayer {
    /// The facts (feet, box, eyes, game mode, ...).
    pub facts: PlayerFacts,
    /// The UUID (the entity id by default).
    pub uuid: u128,
    /// The living state.
    pub state: LivingState,
    /// The living outbox.
    pub events: LivingEvents,
    /// The server-side motion.
    pub motion: Vec3,
    /// Yaw.
    pub yaw: f32,
    /// Pitch.
    pub pitch: f32,
    /// Gliding.
    pub fall_flying: bool,
    /// The entity id this player rides (M11d SK-R link state).
    pub vehicle: Option<i32>,
    /// The last player-input keys (M11d SK-R: the rider input of a ridden mob).
    pub ride_input: crate::entity::riding::RideInput,
    /// `boardingCooldown`: ticks left before the player may board again.
    pub boarding_cooldown: i32,
    /// The jump charge (0 to 100) of the last riding-jump command (M11d SK-R).
    pub jump_power: f32,
    /// The shoulder entities (M11d SK-M: round trip only, PR makes them live).
    pub shoulders: crate::entity::mob::shoulder::ShoulderData,
    /// The game time a shoulder entity last landed (M11d PR: the release cooldown).
    pub shoulder_time: i64,
    /// The bed it sleeps in (M11d CT), `None` when awake.
    pub sleeping: Option<crate::entity::players::SleepInfo>,
    /// The sleep it woke from since the last read (M11d CT: the wake-up notification).
    pub woke_up: Option<crate::entity::players::SleepInfo>,
    /// `lastHurtByMob` and its timestamp (M11d WF).
    pub last_hurt_by: Option<(EntityRef, i32)>,
    /// `lastHurtMob` and its timestamp (M11d WF).
    pub last_hurt: Option<(EntityRef, i32)>,
    /// The equipment stacks in `EQUIPMENT_ORDER` (the domain tests' Thorns gear);
    /// empty outside the tests that set it.
    pub equipment: Vec<ItemStack>,
}

/// The domain tests' players and [`PlayerPort`] (M10b B9): facts plus a [`LivingState`] each;
/// hurts run [`crate::living::damage::hurt`] at once, changes apply at once (empty equipment,
/// no abilities, as [`MemoryWorld`]'s players).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MemoryPlayers {
    players: BTreeMap<i32, MemoryPlayer>,
}

impl MemoryPlayers {
    /// No players.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds (or replaces) a fresh player with `facts`: a new player's living state, no motion,
    /// UUID = the entity id.
    pub fn add(&mut self, facts: PlayerFacts) {
        let id = facts.entity_id;
        self.players.insert(
            id,
            MemoryPlayer {
                facts,
                uuid: u128::from(id.cast_unsigned()),
                state: LivingState::new_player(),
                events: LivingEvents::new(),
                motion: Vec3::ZERO,
                yaw: 0.0,
                pitch: 0.0,
                fall_flying: false,
                vehicle: None,
                ride_input: crate::entity::riding::RideInput::default(),
                boarding_cooldown: 0,
                jump_power: 0.0,
                shoulders: crate::entity::mob::shoulder::ShoulderData::default(),
                shoulder_time: 0,
                equipment: vec![ItemStack::EMPTY; 8],
                sleeping: None,
                woke_up: None,
                last_hurt_by: None,
                last_hurt: None,
            },
        );
    }

    /// Puts player `id` to sleep in `sleep` (or wakes it with `None`): the tests' bed
    /// state of the cat's relax-on-owner goal.
    pub fn set_sleeping(&mut self, id: i32, sleep: Option<crate::entity::players::SleepInfo>) {
        if let Some(player) = self.players.get_mut(&id) {
            player.sleeping = sleep;
        }
    }

    /// Wakes player `id` up: its sleep moves to the wake-up notification.
    pub fn wake_up(&mut self, id: i32) {
        if let Some(player) = self.players.get_mut(&id)
            && let Some(sleep) = player.sleeping.take()
        {
            player.woke_up = Some(sleep);
        }
    }

    /// The player with entity id `id`.
    pub fn get(&self, id: i32) -> Option<&MemoryPlayer> {
        self.players.get(&id)
    }

    /// The player with entity id `id`, mutable.
    pub fn get_mut(&mut self, id: i32) -> Option<&mut MemoryPlayer> {
        self.players.get_mut(&id)
    }

    /// The players in entity id order.
    pub fn iter(&self) -> impl Iterator<Item = &MemoryPlayer> {
        self.players.values()
    }

    /// Runs the damage pipeline for player `target` now with `knockback`.
    pub fn hurt_with(
        &mut self,
        world: &mut dyn BlockWorld,
        target: i32,
        source: &DamageSource,
        amount: f32,
        knockback: HitKnockback,
    ) -> HurtOutcome {
        let Some(player) = self.players.get_mut(&target) else {
            return HurtOutcome::default();
        };
        // The pipeline's `resolveMobResponsibleForDamage` sets the state memory itself.
        let mut ctx = MemoryLivingCtx {
            world,
            id: target,
            uuid: player.uuid,
            facts: player.facts,
            yaw: player.yaw,
            pitch: player.pitch,
            motion: &mut player.motion,
            knockback,
            events: &mut player.events,
        };
        let outcome = crate::living::damage::hurt(&mut player.state, &mut ctx, source, amount);
        // The record field mirrors the pipeline memory (`setLastHurtByMob`): the domain
        // tests read it straight off the player.
        player.last_hurt_by = player
            .state
            .last_hurt_by_mob
            .map(|(target, stamp)| (target, i32::try_from(stamp).unwrap_or(i32::MAX)));
        outcome
    }
}

/// `PlayerChange::AddEffect` on a memory player: `addEffect(effect, source)` through
/// the player's living context.
fn add_effect_to(
    target: &mut MemoryPlayer,
    world: &mut dyn BlockWorld,
    player: i32,
    effect: crate::living::effects::MobEffectInstance,
    source: Option<crate::entity::EntityRef>,
) {
    let mut ctx = MemoryLivingCtx {
        world,
        id: player,
        uuid: target.uuid,
        facts: target.facts,
        yaw: target.yaw,
        pitch: target.pitch,
        motion: &mut target.motion,
        knockback: HitKnockback::FromSource,
        events: &mut target.events,
    };
    crate::living::effects::add_effect_with_source(&mut target.state, &mut ctx, effect, source);
}

impl PlayerPort for MemoryPlayers {
    fn living(&self, player: i32) -> Option<PlayerLiving> {
        let player = self.players.get(&player)?;
        let facts = &player.facts;
        Some(PlayerLiving {
            entity_id: facts.entity_id,
            uuid: player.uuid,
            alive: facts.alive && !player.state.is_dead_or_dying(),
            spectator: facts.spectator,
            creative: facts.game_mode == GameMode::Creative,
            fire_ticks: player.state.fire_ticks,
            arrow_count: player.state.arrow_count,
            blocking: crate::combat::shield::is_blocking(&player.state),
            fall_flying: player.fall_flying,
            on_ground: facts.on_ground,
            feet: facts.feet,
            bounding_box: facts.bounding_box,
            eyes: facts.eyes,
            motion: player.motion,
            yaw: player.yaw,
            pitch: player.pitch,
            health: player.state.health,
            effects: player.state.effects.active.keys().copied().collect(),
            effect_levels: player
                .state
                .effects
                .active
                .values()
                .map(|e| (e.effect, e.amplifier, e.duration))
                .collect(),
            last_hurt_by: player
                .state
                .last_hurt_by_mob
                .map(|(target, stamp)| (target, i32::try_from(stamp).unwrap_or(i32::MAX)))
                .or(player.last_hurt_by),
            last_hurt: player
                .state
                .last_hurt_mob
                .map(|(target, stamp)| (target, i32::try_from(stamp).unwrap_or(i32::MAX)))
                .or(player.last_hurt),
            knockback_resistance: facts.knockback_resistance,
            #[allow(
                clippy::cast_possible_truncation,
                reason = "vanilla narrows the attribute value to a float"
            )]
            scale: player
                .state
                .attributes
                .value(crate::attribute::definitions::names::SCALE) as f32,
        })
    }

    fn equipment(&self, player: i32) -> Vec<ItemStack> {
        self.players
            .get(&player)
            .map_or_else(Vec::new, |p| p.equipment.clone())
    }

    fn sleeping(&self, player: i32) -> Option<crate::entity::players::SleepInfo> {
        self.players.get(&player).and_then(|p| p.sleeping)
    }

    fn take_wake_up(&mut self, player: i32) -> Option<crate::entity::players::SleepInfo> {
        self.players.get_mut(&player).and_then(|p| p.woke_up.take())
    }

    fn hurt(&mut self, world: &mut dyn BlockWorld, player: i32, hit: &PlayerHit) -> HurtOutcome {
        self.hurt_with(world, player, &hit.source, hit.amount, hit.knockback)
    }

    fn apply_item_blocking(
        &mut self,
        world: &mut dyn BlockWorld,
        player: i32,
        source: &DamageSource,
        amount: f32,
    ) -> f32 {
        let Some(target) = self.players.get_mut(&player) else {
            return 0.0;
        };
        let mut ctx = MemoryLivingCtx {
            world,
            id: player,
            uuid: target.uuid,
            facts: target.facts,
            yaw: target.yaw,
            pitch: target.pitch,
            motion: &mut target.motion,
            knockback: HitKnockback::FromSource,
            events: &mut target.events,
        };
        crate::combat::shield::apply_item_blocking(&mut target.state, &mut ctx, source, amount)
            .unwrap_or(0.0)
    }

    fn set_last_hurt_mob(
        &mut self,
        world: &mut dyn BlockWorld,
        player: i32,
        target: crate::entity::EntityRef,
    ) {
        let living = match target {
            crate::entity::EntityRef::Player(id) => self.players.contains_key(&id),
            crate::entity::EntityRef::Stored(id) => world
                .context_ref()
                .entities
                .get(id)
                .is_some_and(|e| matches!(e.kind, crate::entity::EntityKind::Mob(_))),
        };
        let stamp = world.game_time();
        if let Some(player) = self.players.get_mut(&player) {
            player
                .state
                .set_last_hurt_mob(living.then_some(target), stamp);
        }
    }

    #[allow(clippy::too_many_lines, reason = "one arm per player change")]
    fn apply(&mut self, world: &mut dyn BlockWorld, player: i32, change: PlayerChange) {
        let Some(target) = self.players.get_mut(&player) else {
            return;
        };
        match change {
            PlayerChange::SetFireTicks(ticks) => target.state.fire_ticks = ticks,
            PlayerChange::Ignite { seconds } => {
                // `igniteForSeconds`: `seconds × 20` ticks, truncated.
                #[allow(clippy::cast_possible_truncation, reason = "vanilla's (int) cast")]
                let ticks = (seconds * 20.0) as i32;
                crate::living::tick::ignite_for_ticks(&mut target.state, ticks, false);
            }
            PlayerChange::AddArrow => target.state.arrow_count += 1,
            PlayerChange::AddStinger => target.state.stinger_count += 1,
            PlayerChange::AddEffect { effect, source } => {
                add_effect_to(target, world, player, effect, source);
            }
            PlayerChange::InstantEffect {
                effect,
                amplifier,
                scale,
                source,
                owner,
            } => {
                let damage = source
                    .map(|direct| crate::entity::potion_targets::indirect_magic(direct, owner));
                let mut ctx = MemoryLivingCtx {
                    world,
                    id: player,
                    uuid: target.uuid,
                    facts: target.facts,
                    yaw: target.yaw,
                    pitch: target.pitch,
                    motion: &mut target.motion,
                    knockback: HitKnockback::FromSource,
                    events: &mut target.events,
                };
                crate::living::effects::behaviour::apply_instant_from(
                    &mut target.state,
                    &mut ctx,
                    effect,
                    amplifier,
                    scale,
                    damage.as_ref(),
                );
            }
            PlayerChange::SetMotion(motion) => target.motion = motion,
            PlayerChange::Push(motion) => {
                let m = target.motion;
                target.motion = Vec3::new(m.x + motion.x, m.y + motion.y, m.z + motion.z);
            }
            PlayerChange::Knockback { strength, x, z } => {
                let resistance = target
                    .state
                    .attributes
                    .value(crate::attribute::definitions::names::KNOCKBACK_RESISTANCE);
                target.motion = crate::living::knockback::knockback(
                    target.motion,
                    target.facts.on_ground,
                    strength,
                    x,
                    z,
                    resistance,
                    &mut world.context().entity_random,
                );
            }
            PlayerChange::Teleport { pos, .. } => move_facts(&mut target.facts, pos),
            PlayerChange::Extinguish => target.state.fire_ticks = 0,
            PlayerChange::SetImpulse { impact } => target
                .state
                .impulse
                .set(impact, crate::living::impulse::IMPACT_GRACE),
            PlayerChange::DamageEquipment { slot, amount } => {
                let index = crate::enchant::EQUIPMENT_ORDER
                    .iter()
                    .position(|s| *s == slot)
                    .unwrap_or(0);
                if let Some(stack) = target.equipment.get_mut(index) {
                    let infinite = target.facts.game_mode == GameMode::Creative;
                    crate::inventory::durability::hurt_and_break(
                        stack,
                        amount,
                        infinite,
                        &mut world.context().entity_random,
                    );
                }
            }
            PlayerChange::RemoveEffect { effect } => {
                let mut ctx = MemoryLivingCtx {
                    world,
                    id: player,
                    uuid: target.uuid,
                    facts: target.facts,
                    yaw: target.yaw,
                    pitch: target.pitch,
                    motion: &mut target.motion,
                    knockback: HitKnockback::FromSource,
                    events: &mut target.events,
                };
                crate::living::effects::remove_effect(&mut target.state, &mut ctx, effect);
            }
            // The memory world's players have no portal cooldown.
            PlayerChange::SetPortalCooldown => {}
        }
    }

    fn vehicle(&self, player: i32) -> Option<i32> {
        self.players.get(&player).and_then(|player| player.vehicle)
    }

    fn set_vehicle(&mut self, player: i32, vehicle: Option<i32>) {
        if let Some(target) = self.players.get_mut(&player) {
            target.vehicle = vehicle;
        }
    }

    fn ride_input(&self, player: i32) -> crate::entity::riding::RideInput {
        self.players
            .get(&player)
            .map_or_else(crate::entity::riding::RideInput::default, |player| {
                player.ride_input
            })
    }

    fn set_ride_input(&mut self, player: i32, input: crate::entity::riding::RideInput) {
        if let Some(target) = self.players.get_mut(&player) {
            target.ride_input = input;
        }
    }

    fn boarding_cooldown(&self, player: i32) -> i32 {
        self.players
            .get(&player)
            .map_or(0, |player| player.boarding_cooldown)
    }

    fn set_boarding_cooldown(&mut self, player: i32, ticks: i32) {
        if let Some(target) = self.players.get_mut(&player) {
            target.boarding_cooldown = ticks;
        }
    }

    fn jump_power(&self, player: i32) -> f32 {
        self.players
            .get(&player)
            .map_or(0.0, |player| player.jump_power)
    }

    fn set_jump_power(&mut self, player: i32, power: f32) {
        if let Some(target) = self.players.get_mut(&player) {
            target.jump_power = power;
        }
    }

    fn move_rider(&mut self, player: i32, pos: Vec3) {
        if let Some(target) = self.players.get_mut(&player) {
            move_facts(&mut target.facts, pos);
        }
    }

    fn position(&self, player: i32) -> Option<Vec3> {
        self.players.get(&player).map(|player| player.facts.feet)
    }

    fn turn_rider(&mut self, player: i32, delta_rotation: f32, body_yaw: f32) -> f32 {
        let Some(target) = self.players.get_mut(&player) else {
            return 0.0;
        };
        let (yaw, correction) =
            crate::entity::vehicle::boat::turn_rider_yaw(target.yaw, delta_rotation, body_yaw);
        target.yaw = yaw;
        correction
    }

    fn shoulders(&self, player: i32) -> crate::entity::mob::shoulder::ShoulderData {
        self.players.get(&player).map_or_else(
            crate::entity::mob::shoulder::ShoulderData::default,
            |player| player.shoulders.clone(),
        )
    }

    fn set_shoulders(
        &mut self,
        player: i32,
        shoulders: crate::entity::mob::shoulder::ShoulderData,
    ) {
        if let Some(target) = self.players.get_mut(&player) {
            target.shoulders = shoulders;
        }
    }

    fn shoulder_time(&self, player: i32) -> i64 {
        self.players
            .get(&player)
            .map_or(0, |player| player.shoulder_time)
    }

    fn set_shoulder_time(&mut self, player: i32, time: i64) {
        if let Some(target) = self.players.get_mut(&player) {
            target.shoulder_time = time;
        }
    }
}

/// Moves a player's facts to the feet position `pos` (the box and eyes follow).
fn move_facts(facts: &mut PlayerFacts, pos: Vec3) {
    let (dx, dy, dz) = (
        pos.x - facts.feet.x,
        pos.y - facts.feet.y,
        pos.z - facts.feet.z,
    );
    let b = facts.bounding_box;
    facts.bounding_box = [
        b[0] + dx,
        b[1] + dy,
        b[2] + dz,
        b[3] + dx,
        b[4] + dy,
        b[5] + dz,
    ];
    facts.eyes = Vec3::new(facts.eyes.x + dx, facts.eyes.y + dy, facts.eyes.z + dz);
    facts.feet = pos;
}

/// The [`LivingCtx`] of a [`MemoryWorld`] player: empty equipment, no abilities; the facts,
/// motion and rotation of its [`MemoryPlayer`]; a projectile's knockback direction when the
/// hurt asks for one.
struct MemoryLivingCtx<'a> {
    world: &'a mut dyn BlockWorld,
    id: i32,
    uuid: u128,
    facts: PlayerFacts,
    yaw: f32,
    pitch: f32,
    motion: &'a mut Vec3,
    knockback: HitKnockback,
    events: &'a mut LivingEvents,
}

impl LivingCtx for MemoryLivingCtx<'_> {
    fn entity_id(&self) -> i32 {
        self.id
    }

    fn world(&mut self) -> &mut dyn BlockWorld {
        self.world
    }

    fn is_silent(&self) -> bool {
        self.world
            .context_ref()
            .entities
            .get(self.id)
            .is_some_and(|entity| entity.base.silent)
    }

    fn sound_source(&self) -> crate::world::events::SoundSource {
        match self
            .world
            .context_ref()
            .entities
            .get(self.id)
            .map(|entity| &entity.kind)
        {
            Some(crate::entity::EntityKind::Mob(mob)) => mob.sound_source(),
            _ => crate::world::events::SoundSource::Players,
        }
    }

    fn position(&self) -> Vec3 {
        self.facts.feet
    }

    fn yaw(&self) -> f32 {
        self.yaw
    }

    fn pitch(&self) -> f32 {
        self.pitch
    }

    fn eye_position(&self) -> Vec3 {
        self.facts.eyes
    }

    fn uuid(&self) -> u128 {
        self.uuid
    }

    fn motion(&self) -> Vec3 {
        *self.motion
    }

    fn set_motion(&mut self, motion: Vec3) {
        // `HitKnockback::None`: the hurt pushes nothing.
        if self.knockback != HitKnockback::None {
            *self.motion = motion;
        }
    }

    fn on_ground(&self) -> bool {
        self.facts.on_ground
    }

    fn source_entity(&mut self, entity: EntityRef) -> Option<SourceEntity> {
        let mut source = crate::living::default_source_entity(self.world, entity)?;
        if let HitKnockback::Direction { x, z } = self.knockback {
            source.hurt_knockback = Some((x, z));
        }
        Some(source)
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
        self.events
    }
}

/// The created chunks as the light engine's working set: the chunk being lit and the chunks
/// lit before it.
struct LitSource<'a> {
    chunks: &'a mut FxHashMap<ChunkPos, Chunk>,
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

impl crate::village::raid_store::RaidLevel for MemoryWorld {
    fn raids(&self) -> Option<&crate::village::raid_store::RaidsStore> {
        self.raids.as_ref()
    }

    fn raids_mut(&mut self) -> Option<&mut crate::village::raid_store::RaidsStore> {
        self.raids.as_mut()
    }

    fn mark_raids_dirty(&mut self) {
        self.raids_dirty = true;
    }

    fn take_raids(&mut self) -> Option<crate::village::raid_store::RaidsStore> {
        let store = self.raids.take();
        self.raids_taken = store.is_some();
        store
    }

    fn restore_raids(&mut self, store: crate::village::raid_store::RaidsStore) {
        self.raids = Some(store);
        self.raids_taken = false;
    }
}

impl BlockWorld for MemoryWorld {
    fn as_dyn(&self) -> &dyn BlockWorld {
        self
    }

    fn world_border(&self) -> super::border::WorldBorder {
        self.border
    }

    fn poi_manager(&mut self) -> Option<&mut crate::village::poi::PoiManager> {
        self.poi.as_mut()
    }

    fn raid_level(&mut self) -> Option<&mut dyn crate::village::raid_store::RaidLevel> {
        if self.raids.is_none() && !self.raids_taken {
            return None;
        }
        Some(self)
    }

    fn raid_store(&self) -> Option<&crate::village::raid_store::RaidsStore> {
        self.raids.as_ref()
    }

    fn village_pois_in_range(&self, center: BlockPos, radius: i32) -> Vec<BlockPos> {
        let Some(poi) = self.poi.as_ref() else {
            return Vec::new();
        };
        poi.get_in_range(
            crate::village::poi::PoiKind::is_village,
            center,
            radius,
            crate::village::poi::Occupancy::IsOccupied,
        )
        .into_iter()
        .map(crate::village::poi::PoiRecord::pos)
        .collect()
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

    fn state_reads_chunks(&self) -> bool {
        true
    }

    fn state(&self, pos: BlockPos) -> u16 {
        self.chunks
            .get(&pos.chunk())
            .map_or(0, |c| c.block(local(pos.x), pos.y, local(pos.z)))
    }

    fn poi_type(&self, pos: BlockPos) -> Option<crate::village::poi::PoiKind> {
        self.poi.as_ref()?.get_type(pos)
    }

    fn meeting_point_near(&self, center: BlockPos, radius: i32) -> Option<BlockPos> {
        self.poi.as_ref()?.find_meeting_point(center, radius)
    }

    fn poi_find_all_with_type(
        &self,
        kind: crate::village::poi::PoiKind,
        filter: &mut dyn FnMut(BlockPos) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: crate::village::poi::Occupancy,
    ) -> Vec<BlockPos> {
        let Some(poi) = self.poi.as_ref() else {
            return Vec::new();
        };
        // The manager's scan order, then the caller's filter (which only rejects positions).
        poi.get_in_range(|k| k == kind, center, radius, occupancy)
            .into_iter()
            .map(crate::village::poi::PoiRecord::pos)
            .filter(|&pos| filter(pos))
            .collect()
    }

    fn poi_find_closest(
        &self,
        matches: &dyn Fn(crate::village::poi::PoiKind) -> bool,
        center: BlockPos,
        radius: i32,
        occupancy: crate::village::poi::Occupancy,
    ) -> Option<(crate::village::poi::PoiKind, BlockPos)> {
        self.poi
            .as_ref()?
            .find_closest_with_type(matches, center, radius, occupancy)
    }

    fn poi_sections_to_village(&self, pos: SectionPos) -> i32 {
        self.poi
            .as_ref()
            .map_or(crate::village::poi::MAX_VILLAGE_DISTANCE + 1, |poi| {
                poi.sections_to_village(pos)
            })
    }

    fn for_each_state(&self, min: BlockPos, max: BlockPos, visit: &mut dyn FnMut(BlockPos, u16)) {
        super::for_each_chunk_state(
            min,
            max,
            |chunk| (!self.unloaded.contains(&chunk)).then(|| self.chunks.get(&chunk)),
            visit,
        );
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
        self.context.block_entities.note_removed(pos);
        self.context.block_entities.invalidate(pos);
        self.context.game_events.unregister_block_entities_at(pos);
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

    fn exploration_maps(&self) -> Option<&dyn crate::exploration::ExplorationMaps> {
        self.exploration_maps.as_deref()
    }

    fn find_nearest_eye_structure(&self, _pos: BlockPos) -> Option<BlockPos> {
        self.eye_structure
    }

    fn find_nearest_dolphin_structure(&self, _pos: BlockPos) -> Option<BlockPos> {
        self.dolphin_structure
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

    fn handle_game_event(
        &mut self,
        delivery: super::game_event::Delivery,
        event: super::game_event::GameEvent,
        context: &super::game_event::GameEventContext,
        origin: Vec3,
    ) -> bool {
        self.game_event_deliveries.push(delivery);
        let block = crate::entity::ai::goal::target::block_of(origin);
        let moment = (self.state(block), self.context.events.events().len());
        self.game_event_moments.push(moment);
        self.game_event_records.push(GameEventPost {
            event,
            origin,
            context: *context,
        });
        // The deliveries are recorded, and real block-entity listeners still run (M11c2 SC).
        super::game_event::route_delivery(self, delivery, event, context, origin)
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
    /// phase consumes the player requests of the entity outbox while other entity events stay
    /// queued.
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
