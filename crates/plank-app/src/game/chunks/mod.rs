//! The chunk lifecycle: tickets around players, loads from storage, generation of missing
//! chunks, delayed unloads that save dirty chunks, and per-chunk autosave (R70-R78).
//!
//! [`ChunkManager`] owns one holder per wanted position. A holder moves
//! `Queued → Loading → (Generating →) Ready` and is removed by a delayed unload once no player
//! needs it. A `Ready` chunk is then lit by the lighting step (`game::light`, M8 D34) and may
//! be sent once it and its 8 neighbours are lit. Storage completions arrive between ticks
//! ([`ChunkManager::on_loaded`], [`ChunkManager::on_save_failed`]) in any order across
//! positions (G8): every decision is made from the holder's own state, epochs and the
//! `doomed` flag, never from the order in which other positions complete.
//!
//! The invariants the rest of the server relies on:
//!
//! * at most one `load_chunk` is outstanding per position, and a `Loading` holder lives until
//!   its completion arrives (R73);
//! * a holder's `intent` is fixed when it becomes `Generating` or `Ready` and never changes;
//! * a `Volatile` chunk is never handed to storage (D9, D10, R25).
//!
//! # Entities (M7 D27)
//!
//! Each completed load carries the chunk's entity slot ([`EntitySlot`]): `minecraft:item`
//! entities with a decodable `Item` are simulated; every other entity Plank does not simulate
//! stays opaque, in disk order. Whenever the terrain is saved or checked (unload, autosave,
//! `/save-all`, shutdown), the entities of a `Ready`, persistent chunk with a writable slot are
//! saved too if they may have changed: the opaque ones as loaded, then the simulated ones in
//! the chunk. A slot whose list became empty is cleared once.
//!
//! M10 (design D7, D9, D13): every simulated kind (items, orbs, falling blocks, primed TNT,
//! static entities) lives in the level's entity store, in the rules' context. A completed load
//! decodes them with the entity codecs into records ([`EntitySlot::pending_records`]); when the
//! chunk becomes `Ready` they move into the [`ItemStore`]'s record side, from where the game
//! loop adds them to the entity store (`game::entities`). The game loop hands back the disk form
//! of the store's records per chunk after every phase that may change them, so a save writes
//! the opaque entities, then the records of the chunk's current position. An entity that moved
//! into a chunk with no loaded slot stays in the store, hidden, until the chunk loads or its
//! slot is read and written with it (`strays`). Unloading a chunk tells the game loop to drop
//! its records from the store.
//!
//! M12 layer 7: a generated chunk carries the entities its structures spawned
//! ([`Chunk::generated_entities`]). When it becomes `Ready` they join its entity slot
//! (`EntitySlot::adopt_generated`): the store's kinds as pending records, every other kind
//! (villagers, illagers, golems, cats, minecarts, ... which Plank does not simulate yet, a gap
//! left to M11) opaque, so they are saved with the chunk's entities and round-trip unchanged.
//!
//! # Ticking levels (M9 D5)
//!
//! The lifecycle changes the ticking levels react to (a holder becoming `Ready`, being lit,
//! a `Ready` holder unloading) are queued as [`ChunkTransition`]s and taken by the game loop's
//! step 5b ([`ChunkManager::take_transitions`]); the levels themselves live in
//! [`ticking::TickingAreas`].

mod autosave;
mod generation;
mod holder;
mod retrogen;
mod strays;
mod tickets;
pub(crate) mod ticking;
mod unload;

use std::collections::{BTreeMap, VecDeque};

use plank_data::dimension::DimensionType;
use plank_game::entity::mob::kinds::villager::PoiClaim;
use plank_game::entity::store::{EntityStore, Visibility};
use plank_game::world::WorldBorder;
use plank_ports::{
    ChunkGenerator, ChunkKey, ChunkLoadResult, ChunkSave, ConnectionId, EntityLoadResult,
    EntitySave, LevelId, PoiLoadResult, SaveIntent, StorageError, StorageErrorKind, WorldStorage,
};
use plank_types::ChunkPos;
use plank_world::{Chunk, ProtoCarry};
use rustc_hash::FxHashMap;
use tracing::warn;

use super::entities::ItemStore;
use super::light::{LightSettings, Lighting};
use crate::StorageTuning;
pub(crate) use generation::{GenerationPool, GenerationQueue};
pub(crate) use holder::{
    ChunkHolder, EntitySlot, HolderState, Persistence, RetrogenPending, VolatileReason,
};

/// One blocking step of an ensured read: read the position, or run what it owes.
enum EnsureStep {
    Load,
    Generate {
        persistence: Persistence,
        intent: SaveIntent,
        carry: Option<Box<ProtoCarry>>,
        retrogen: Option<Box<RetrogenPending>>,
    },
}

/// Steps a blocking ensured read may take before it gives up (a retrogen neighbour cycle,
/// or a worker that never answers): the command then reads what is there.
const MAX_ENSURE_STEPS: usize = 32;
/// The retrogen neighbour chain a blocking ensured read follows.
const MAX_ENSURE_DEPTH: usize = 4;

/// Why a pending retrogen cannot run yet.
enum RetrogenWait {
    /// This neighbour position is not resolved yet.
    Neighbour(ChunkPos),
    /// The generator has no 26.4 biomes step.
    NoStep,
}

/// What one retrogen attempt produced.
enum RetrogenOutcome {
    /// The step ran (or was already done); the chunk was finished into its holder.
    Finished,
    /// A neighbour is needed first.
    Wait(Box<RetrogenPending>, RetrogenWait),
    /// The step was handed to the generation workers; its result arrives in
    /// [`ChunkManager::on_retrogen_upscaled`].
    Submitted(Box<RetrogenPending>, generation::CancelFlag),
}

/// The stored noise cells of every section, bottom first.
type NoiseBiomes = std::sync::Arc<Vec<Vec<u32>>>;

/// A position's stored noise biomes and whether its biomes step ran.
#[derive(Debug, Clone)]
struct RetrogenNoise {
    /// The 64 noise cells of every section, bottom first.
    noise: std::sync::Arc<Vec<Vec<u32>>>,
    /// The step ran: the noise is only kept for neighbours that still owe theirs.
    stepped: bool,
}

/// A lifecycle change the ticking levels react to (M9 design D5), queued for step 5b.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChunkTransition {
    /// The holder became `Ready` (Plank's FULL): its tick containers are registered.
    Ready(ChunkPos),
    /// The `Ready` holder was lit.
    Lit(ChunkPos),
    /// A holder that had been `Ready` was unloaded.
    Unloaded(ChunkPos),
}

/// What a lifecycle step needs from outside the manager.
#[derive(Clone, Copy)]
pub(crate) struct ChunkCtx<'a> {
    /// Where chunks are loaded from and saved to.
    pub storage: &'a dyn WorldStorage,
    /// Makes chunks storage does not have.
    pub generator: &'a dyn ChunkGenerator,
    /// The game time written as `LastUpdate` of saved chunks.
    pub game_time: i64,
    /// The level's entity store, from which the disk form of its records is built when
    /// entities are saved (see [`ItemStore`]); `None` where no store exists (unit tests).
    pub entities: Option<&'a EntityStore>,
}

/// What one [`ChunkManager::tick`] did (for tests and diagnostics).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ChunkTickStats {
    /// Holders removed by unloading.
    pub unloaded: u32,
    /// Of those, dirty persistent chunks handed to storage.
    pub saved_on_unload: u32,
    /// `load_chunk` calls issued.
    pub loads_issued: u32,
    /// Chunks generated.
    pub generated: u32,
    /// Dirty chunks autosaved (counted toward the per-tick cap).
    pub autosaved: u32,
    /// Chunks lit by the lighting step (M8 D34).
    pub lit: u32,
}

/// A timed entry of the unload or autosave queue. Delays are constant per manager, so both
/// queues stay sorted by `due` when entries are appended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Scheduled {
    due: u64,
    pos: ChunkPos,
    epoch: u32,
}

/// One player's tickets: the centre of their loaded square, the positions still to load
/// (nearest first) and the loads they have in flight.
#[derive(Debug)]
struct PlayerTickets {
    center: ChunkPos,
    queue: VecDeque<ChunkPos>,
    in_flight: usize,
    /// `PlayerMap`'s ignored flag: a spectator while `spectators_generate_chunks` is off owns
    /// no tickets (chunks others load are still sent to them).
    ignored: bool,
}

/// Which tick a chunk lifecycle step belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LifecycleStep {
    /// A tick of a running server.
    Running,
    /// A tick of a frozen game (`/tick freeze`, outside a step or a sprint): timed tickets
    /// keep their time.
    Frozen,
    /// A tick of a server paused because it is empty (`game::paused`).
    Paused,
}

/// The loaded chunks of one level and their lifecycle.
#[derive(Debug)]
pub(crate) struct ChunkManager {
    level: LevelId,
    dimension: &'static DimensionType,
    /// Radius of each player's loaded square: server view distance + 2 (R70).
    radius: i32,
    loads_per_player: usize,
    tuning: StorageTuning,
    pub(in crate::game) holders: FxHashMap<ChunkPos, ChunkHolder>,
    /// Ordered by connection id, which is the round-robin order of loads (R73).
    players: BTreeMap<ConnectionId, PlayerTickets>,
    /// Loads in flight over all players, doomed ones included.
    in_flight: usize,
    /// Source of unload and autosave epochs (never reused while a stale entry could exist).
    next_epoch: u32,
    unloads: VecDeque<Scheduled>,
    autosaves: VecDeque<Scheduled>,
    generation: VecDeque<ChunkPos>,
    /// The player who issues first in the next tick's round-robin.
    next_player: Option<ConnectionId>,
    /// `/save-off` clears it (vanilla's `ServerLevel.noSave`): autosave skips chunks.
    autosave: bool,
    /// The simulated item entities of the loaded chunks (D26, D27).
    pub items: ItemStore,
    /// The light engine, the lighting queue and the changed-light holders (M8).
    pub(in crate::game) lighting: Lighting,
    /// The ticking levels (M9 D5).
    pub(in crate::game) ticking: ticking::TickingAreas,
    /// Lifecycle transitions not taken yet, in order (M9 D5).
    transitions: Vec<ChunkTransition>,
    /// Chunks whose POI tickets wait to be reconciled against the living villagers'
    /// memories, queued when the chunk became Ready and drained by the game loop once
    /// the chunk's loaded villagers have joined the store.
    poi_reconcile_pending: Vec<ChunkPos>,
    /// The `ender_pearl` tickets (M10b B22, `tickets.rs`).
    pearl_tickets: tickets::TimedTickets,
    /// The `portal` tickets (M12 Q2, `tickets.rs`).
    portal_tickets: tickets::TimedTickets,
    /// The chunks portal journeys wait for (M12 Q2, `tickets.rs`).
    travel_tickets: tickets::TimedTickets,
    /// The `player_spawn` tickets of joins waiting for their spawn area (M12 SP,
    /// `tickets.rs`).
    spawn_tickets: tickets::TimedTickets,
    /// The level's `forced` chunk tickets (`/forceload`): kept loaded and simulated until
    /// removed, without a timeout, and saved with the level.
    forced_chunks: std::collections::BTreeSet<ChunkPos>,
    /// The level's world border (vanilla `WorldBorder`), kept here so every view over the
    /// level's chunks (the entity physics, the interaction rules) reads the real one.
    pub(in crate::game) world_border: WorldBorder,
    /// The level's nether portal points of interest (M12 Q2, `game::portal`).
    pub(in crate::game) portals: super::portal::PortalIndex,
    /// The level's village points of interest (M11e PO, `game::village::poi`): the real
    /// `PoiManager` the villager packages reach through `BlockWorld::poi_manager`.
    pub(in crate::game) poi: super::village::poi::PoiLevel,
    /// Positions a portal search loads only to read their portal blocks, in request order
    /// (M12 Q2).
    probes: VecDeque<ChunkPos>,
    /// Chunks that are not loaded but hold records of the entity store, each with the loaded
    /// chunks those came from (`strays`).
    strays: BTreeMap<ChunkPos, Vec<ChunkPos>>,
    /// The entity slots read for strays and not written yet.
    stray_reads: Vec<(ChunkPos, EntityLoadResult)>,
    /// Steps run while the server was paused: added to the tick count for unload delays,
    /// which go on while the tick count stands still.
    paused_steps: u64,
    /// The level's queue into the workers that generate slow chunks off the tick thread, when
    /// the generator asks for them ([`ChunkGenerator::offload`]); without it generation runs
    /// in [`ChunkManager::tick`].
    generation_pool: Option<GenerationQueue>,
    /// The debug world's block view, applied to every chunk that becomes ready.
    debug: Option<plank_world::DebugBlocks>,
    /// The stored noise biomes of every chunk loaded with a 26.4 retrogen, kept while its
    /// holder lives (or a probe read it for a neighbour): a neighbour's biomes step reads
    /// them, in any load order, as the official server keeps its `NoiseBiomeChunk` until the
    /// chunk is promoted. `stepped` says whether that chunk ran its own step already.
    retrogen_noise: FxHashMap<ChunkPos, RetrogenNoise>,
    /// Positions whose answer for a retrogen is the generator's source: finished chunks,
    /// chunks generated in this session and chunks not in the file.
    retrogen_resolved: rustc_hash::FxHashSet<ChunkPos>,
    /// Retrogen chunks waiting for a neighbour, by the position they wait for.
    retrogen_waiting: FxHashMap<ChunkPos, Vec<ChunkPos>>,
    /// The one position each waiting chunk waits for (so it is listed once).
    retrogen_waiting_for: FxHashMap<ChunkPos, ChunkPos>,
    /// Chunks that became ready and may drop their kept noise now that a neighbour resolved.
    retrogen_checks: VecDeque<ChunkPos>,
    /// Work steps taken by [`ChunkManager::prune_retrogen`] (tests: independent of the
    /// number of loaded chunks when the bookkeeping stays local).
    #[cfg(test)]
    retrogen_prune_steps: u64,
    /// Positions whose in-flight load was read synchronously by
    /// [`ChunkManager::ensure_ready`]: the load's own completion is dropped when it arrives.
    consumed_loads: rustc_hash::FxHashSet<ChunkPos>,
}

impl ChunkManager {
    /// An empty manager for `level`, sized for the server view distance.
    pub fn new(
        level: LevelId,
        dimension: &'static DimensionType,
        view_distance: u8,
        tuning: &StorageTuning,
    ) -> Self {
        Self {
            level,
            dimension,
            radius: i32::from(view_distance) + 2,
            loads_per_player: tuning.loads_per_player(view_distance),
            tuning: *tuning,
            holders: FxHashMap::default(),
            players: BTreeMap::new(),
            in_flight: 0,
            next_epoch: 1,
            unloads: VecDeque::new(),
            autosaves: VecDeque::new(),
            generation: VecDeque::new(),
            next_player: None,
            autosave: true,
            items: ItemStore::default(),
            lighting: Lighting::default(),
            ticking: ticking::TickingAreas::default(),
            transitions: Vec::new(),
            poi_reconcile_pending: Vec::new(),
            pearl_tickets: tickets::TimedTickets::default(),
            portal_tickets: tickets::TimedTickets::default(),
            travel_tickets: tickets::TimedTickets::default(),
            spawn_tickets: tickets::TimedTickets::default(),
            forced_chunks: std::collections::BTreeSet::new(),
            world_border: WorldBorder::new(),
            portals: super::portal::PortalIndex::default(),
            poi: super::village::poi::PoiLevel::new(),
            probes: VecDeque::new(),
            strays: BTreeMap::new(),
            stray_reads: Vec::new(),
            paused_steps: 0,
            generation_pool: None,
            debug: None,
            retrogen_noise: FxHashMap::default(),
            retrogen_resolved: rustc_hash::FxHashSet::default(),
            retrogen_waiting: FxHashMap::default(),
            retrogen_waiting_for: FxHashMap::default(),
            retrogen_checks: VecDeque::new(),
            #[cfg(test)]
            retrogen_prune_steps: 0,
            consumed_loads: rustc_hash::FxHashSet::default(),
        }
    }

    /// Makes the chunks of this level debug chunks ([`Chunk::set_debug_blocks`]) from now on,
    /// and the loaded ones too.
    pub fn set_debug(&mut self, blocks: Option<plank_world::DebugBlocks>) {
        self.debug = blocks;
        for holder in self.holders.values_mut() {
            if let HolderState::Ready { chunk, .. } = &mut holder.state {
                chunk.set_debug_blocks(blocks);
            }
        }
    }

    /// Makes chunks through `queue` (the level's queue into the shared worker pool, see
    /// [`generation`]) from now on: results arrive through the pool's sink and are handed to
    /// [`ChunkManager::on_generated`].
    pub fn offload_generation(&mut self, queue: GenerationQueue) {
        self.generation_pool = Some(queue);
    }

    /// The server's view distance in chunks (the load radius less its two-chunk margin).
    pub fn view_distance(&self) -> i32 {
        self.radius - 2
    }

    /// Takes the generation creature pass of the chunk at `pos` once: `true` the first time it
    /// is asked for a newly generated chunk that is `Ready` and lit with its 8 neighbours
    /// `Ready` and lit (the pass reads the biome around the chunk's corner and the light its
    /// animal rule reads; a neighbour lit later still writes its light into this chunk, so
    /// running the pass before every neighbour is lit would make the spawns depend on which
    /// neighbour was lit first).
    pub fn take_generation_spawn(&mut self, pos: ChunkPos) -> bool {
        let neighbours_lit = (-1..=1).all(|dx| {
            (-1..=1).all(|dz| {
                self.holders
                    .get(&ChunkPos::new(pos.x + dx, pos.z + dz))
                    .is_some_and(|holder| holder.is_ready() && holder.light.lit)
            })
        });
        if !neighbours_lit {
            return false;
        }
        let Some(holder) = self
            .holders
            .get_mut(&pos)
            .filter(|holder| holder.is_ready() && holder.light.lit)
        else {
            return false;
        };
        if !std::mem::take(&mut holder.generation_spawn_pending) {
            return false;
        }
        // The chunk reaches `SPAWN`: it is stored FULL from now on.
        if let HolderState::Ready { chunk, .. } = &mut holder.state {
            chunk.set_creature_pass_pending(false);
            retrogen::creature_pass_done(chunk);
        }
        true
    }

    /// Takes the lifecycle transitions queued since the last call, in order (step 5b).
    pub fn take_transitions(&mut self) -> Vec<ChunkTransition> {
        std::mem::take(&mut self.transitions)
    }

    /// M11e BR: reconciles a chunk that became `Ready` (FULL) with the level's POI index
    /// (`PoiManager.checkConsistencyWithBlocks` for every section).
    pub fn reconcile_poi(&mut self, pos: ChunkPos) {
        let Some(chunk) = self.holders.get(&pos).and_then(ChunkHolder::chunk) else {
            return;
        };
        self.poi.on_chunk_ready(chunk);
        // The chunk's tickets wait for its villagers: they join the store in the entity
        // phase, and only then can a saved ticket be told from a held one.
        if !self.poi_reconcile_pending.contains(&pos) {
            self.poi_reconcile_pending.push(pos);
        }
    }

    /// Whether the one-time POI ticket repair may run on this world (set at level
    /// open from the world's brand and repair record; see `PoiLevel`).
    pub fn set_poi_repair_eligible(&mut self, eligible: bool) {
        self.poi.set_poi_repair_eligible(eligible);
    }

    /// Whether the repair ran in this session (recorded by the next level save).
    pub fn poi_repair_done_pending(&self) -> bool {
        self.poi.poi_repair_done_pending()
    }

    /// The pending chunks whose POI search range is fully loaded, taken out by the
    /// game loop after it adopted the loaded records; the rest stay queued. A
    /// pending chunk is only due once every chunk within the villagers' POI search
    /// range (48 blocks: three chunks either way) is `Ready`, so a holder sitting
    /// in a not-yet-loaded chunk is counted before its ticket can be freed. On a
    /// world that is not eligible the queue is simply dropped.
    pub fn take_ready_poi_reconcile(&mut self) -> Vec<ChunkPos> {
        if !self.poi.poi_repair_eligible() {
            self.poi_reconcile_pending.clear();
            return Vec::new();
        }
        let mut ready = Vec::new();
        let mut waiting = Vec::new();
        for pos in std::mem::take(&mut self.poi_reconcile_pending) {
            if self.poi_search_range_loaded(pos) {
                ready.push(pos);
            } else {
                waiting.push(pos);
            }
        }
        self.poi_reconcile_pending = waiting;
        ready
    }

    /// Whether every chunk within the villagers' POI search range of `pos` (48
    /// blocks, three chunks either way) is `Ready` (its villagers are in the store).
    fn poi_search_range_loaded(&self, pos: ChunkPos) -> bool {
        (-3..=3).all(|dx| {
            (-3..=3).all(|dz| {
                self.holders
                    .get(&ChunkPos::new(pos.x + dx, pos.z + dz))
                    .is_some_and(ChunkHolder::is_ready)
            })
        })
    }

    /// Frees the tickets of `pos`'s records that none of `claims` (the living
    /// villagers' memories) holds; see [`super::village::poi::PoiLevel::reconcile_chunk`].
    pub fn reconcile_poi_holders(
        &mut self,
        pos: ChunkPos,
        claims: &[plank_game::entity::mob::kinds::villager::PoiClaim],
    ) {
        self.poi.reconcile_chunk(pos, claims);
    }

    /// Queues a lifecycle transition for step 5b.
    pub(in crate::game) fn push_transition(&mut self, transition: ChunkTransition) {
        self.transitions.push(transition);
    }

    /// The chunks whose post-processing is due after `transitions`: `Ready`, not processed yet
    /// and [sendable](ChunkManager::is_sendable) (the chunk and its 8 neighbours are full and
    /// lit, vanilla's `prepareTickingChunk` range), in ascending packed-key order. Each is
    /// marked processed; only chunks next to a chunk that was just lit can have become due.
    pub fn take_post_process_due(&mut self, transitions: &[ChunkTransition]) -> Vec<ChunkPos> {
        let mut candidates: Vec<ChunkPos> = Vec::new();
        for transition in transitions {
            if let ChunkTransition::Lit(pos) = *transition {
                for dx in -1..=1 {
                    for dz in -1..=1 {
                        candidates.push(ChunkPos::new(pos.x + dx, pos.z + dz));
                    }
                }
            }
        }
        candidates.sort_unstable_by_key(|pos| pos.pack());
        candidates.dedup();
        let mut due = Vec::new();
        for pos in candidates {
            let ready = self
                .holders
                .get(&pos)
                .is_some_and(|h| h.is_ready() && !h.post_processed);
            if ready
                && self.is_sendable(pos)
                && let Some(holder) = self.holders.get_mut(&pos)
            {
                holder.post_processed = true;
                due.push(pos);
            }
        }
        due
    }

    /// Whether the chunk at `pos` is block ticking (M9 D5).
    pub fn is_block_ticking(&self, pos: ChunkPos) -> bool {
        self.ticking.is_block_ticking(&self.holders, pos)
    }

    /// Applies the `[light]` settings of `plank.toml`.
    pub fn set_light_settings(&mut self, settings: LightSettings) {
        self.lighting.settings = settings;
    }

    /// The `[light]` settings in use.
    #[cfg(test)]
    pub fn light_settings(&self) -> LightSettings {
        self.lighting.settings
    }

    /// A fresh epoch value.
    fn epoch(&mut self) -> u32 {
        let epoch = self.next_epoch;
        self.next_epoch = self.next_epoch.wrapping_add(1);
        epoch
    }

    /// The storage key of `pos`.
    fn key(&self, pos: ChunkPos) -> ChunkKey {
        ChunkKey::new(self.level, pos)
    }

    /// The lifecycle step of a running tick ([`ChunkManager::step`]).
    #[cfg(test)]
    pub fn tick(&mut self, now: u64, ctx: &ChunkCtx<'_>) -> ChunkTickStats {
        self.step(LifecycleStep::Running, now, ctx)
    }

    /// The time unload delays are counted in, at tick count `now`.
    fn unload_time(&self, now: u64) -> u64 {
        now.saturating_add(self.paused_steps)
    }

    /// Whether lifecycle transitions wait for [`ChunkManager::take_transitions`].
    pub fn has_transitions(&self) -> bool {
        !self.transitions.is_empty()
    }

    /// Runs one lifecycle step, in the order of §4.1: the `ender_pearl` tickets' count-down
    /// (M10b B22), unloads, loads, generation, lighting (M8 D34), autosave. A frozen game
    /// leaves the count-down out, as the official chunk source does; a paused server counts
    /// down, frozen or not (Paper's paused tick), and leaves the autosave out.
    pub fn step(&mut self, step: LifecycleStep, now: u64, ctx: &ChunkCtx<'_>) -> ChunkTickStats {
        let mut stats = ChunkTickStats::default();
        if step == LifecycleStep::Paused {
            self.paused_steps += 1;
        }
        if step != LifecycleStep::Frozen {
            self.purge_pearl_tickets(now);
        }
        self.run_unloads(self.unload_time(now), ctx, &mut stats);
        // A holder can go without having been read while a place waits for its records.
        for pos in self.poi.waiting_releases() {
            self.read_once(pos);
        }
        stats.loads_issued = self.issue_loads(ctx.storage);
        self.run_generation(now, ctx, &mut stats);
        self.run_retrogen_checks();
        stats.lit = self.run_lighting();
        if step != LifecycleStep::Paused {
            self.run_autosave(now, ctx, &mut stats);
        }
        stats
    }

    /// [`ChunkManager::on_loaded_with_records`] without stored entities and POI (lifecycle tests).
    #[cfg(test)]
    pub fn on_loaded(&mut self, pos: ChunkPos, result: ChunkLoadResult, now: u64) {
        self.on_loaded_with_records(
            pos,
            result,
            EntityLoadResult::Missing,
            PoiLoadResult::Missing,
            now,
            true,
        );
    }

    /// A storage load completed (R78), with the chunk's entity slot (D27) and its POI
    /// record: the stored tickets are in the index before anyone sees the chunk. The holder must be
    /// `Loading`; anything else is a bug in the lifecycle (two loads for one position) and is
    /// ignored with a warning.
    #[allow(
        clippy::too_many_lines,
        reason = "one match over the load result, each arm documented"
    )]
    pub fn on_loaded_with_records(
        &mut self,
        pos: ChunkPos,
        result: ChunkLoadResult,
        entities: EntityLoadResult,
        poi: PoiLoadResult,
        now: u64,
        mob_griefing: bool,
    ) {
        // A blocking ensured read already handled this load: its result is stale now.
        if self.consumed_loads.remove(&pos) {
            return;
        }
        let Some(holder) = self.holders.get_mut(&pos) else {
            warn!(
                "Chunk [{}, {}] finished loading but is not loaded",
                pos.x, pos.z
            );
            return;
        };
        let HolderState::Loading { doomed } = holder.state else {
            warn!(
                "Chunk [{}, {}] finished loading but was not loading",
                pos.x, pos.z
            );
            return;
        };
        if let Some(player) = holder
            .issued_by
            .take()
            .and_then(|id| self.players.get_mut(&id))
        {
            player.in_flight = player.in_flight.saturating_sub(1);
        }
        self.in_flight = self.in_flight.saturating_sub(1);
        let key = ChunkKey::new(self.level, pos);
        if doomed {
            self.poi.release_stored(key, poi);
            self.holders.remove(&pos);
            self.retrogen_noise.remove(&pos);
            self.retrogen_resolved.remove(&pos);
            // A retrogen chunk waiting for this position asks again from the file.
            self.wake_retrogen(pos);
            self.prune_retrogen(pos);
            return;
        }
        // M12 Q2: a probe nobody else wants is read and dropped; nothing is generated.
        if holder.probe && holder.refs == 0 {
            if let ChunkLoadResult::Loaded(chunk) = &result {
                self.portals.scan(chunk);
                // A retrogen neighbour read only to answer: keep that one small answer,
                // not the chunk.
                match retrogen::stored(chunk) {
                    Some(retrogen::Stored::Owed(noise)) => {
                        self.retrogen_noise.insert(
                            pos,
                            RetrogenNoise {
                                noise: std::sync::Arc::new(noise),
                                stepped: false,
                            },
                        );
                    }
                    Some(retrogen::Stored::Stepped(noise)) => {
                        self.retrogen_noise.insert(
                            pos,
                            RetrogenNoise {
                                noise: std::sync::Arc::new(noise),
                                stepped: true,
                            },
                        );
                    }
                    None => {
                        if self.retrogen_waiting.contains_key(&pos) {
                            self.retrogen_resolved.insert(pos);
                        }
                    }
                }
            } else {
                self.portals.mark_scanned(pos);
                if self.retrogen_waiting.contains_key(&pos) {
                    self.retrogen_resolved.insert(pos);
                }
            }
            self.poi.release_stored(key, poi);
            self.holders.remove(&pos);
            self.wake_retrogen(pos);
            self.prune_retrogen(pos);
            if self.strays.contains_key(&pos) {
                self.stray_reads.push((pos, entities));
            }
            return;
        }
        self.poi.on_poi_loaded(key, poi);
        // Refused and corrupt chunks were already logged by the storage adapter.
        let generating = |persistence, intent, carry| HolderState::Generating {
            persistence,
            intent,
            carry,
            retrogen: None,
        };
        // M11b: a stored chunk still owing its creature pass (a vanilla or Paper chunk at
        // `light`, Plank's own runtime edge chunks included) takes it once ready, and the entities
        // its proto form kept join its entity slot.
        let mut generated = Vec::new();
        let mut creature_pass = false;
        holder.state = match result {
            ChunkLoadResult::Loaded(mut chunk) => match retrogen::stored(&chunk) {
                Some(retrogen::Stored::Owed(noise_biomes)) => {
                    // A stored 26.4 chunk that only owes the biomes step: its content waits
                    // in `Generating` until the step runs from its stored noise biomes. The
                    // noise stays for the neighbours' steps, in any load order.
                    self.retrogen_resolved.remove(&pos);
                    let noise_biomes = std::sync::Arc::new(noise_biomes);
                    self.retrogen_noise.insert(
                        pos,
                        RetrogenNoise {
                            noise: std::sync::Arc::clone(&noise_biomes),
                            stepped: false,
                        },
                    );
                    generated = chunk.take_generated_entities();
                    HolderState::Generating {
                        persistence: Persistence::Persistent,
                        intent: SaveIntent::Update,
                        carry: None,
                        retrogen: Some(Box::new(RetrogenPending {
                            chunk,
                            noise_biomes,
                        })),
                    }
                }
                Some(retrogen::Stored::Stepped(noise_biomes)) => {
                    // The step ran before; the noise still answers the neighbours that owe
                    // theirs. The content is usable as it is.
                    self.retrogen_resolved.remove(&pos);
                    self.retrogen_noise.insert(
                        pos,
                        RetrogenNoise {
                            noise: std::sync::Arc::new(noise_biomes),
                            stepped: true,
                        },
                    );
                    self.retrogen_checks.push_back(pos);
                    HolderState::Ready {
                        chunk: {
                            chunk.set_debug_blocks(self.debug);
                            generated = chunk.take_generated_entities();
                            creature_pass = chunk.creature_pass_pending();
                            chunk
                        },
                        persistence: Persistence::Persistent,
                        intent: SaveIntent::Update,
                    }
                }
                None => {
                    // A loaded chunk answers from its holder; no retrogen bookkeeping is kept
                    // for it here (a probe of an unloaded position remembers it instead).
                    self.retrogen_noise.remove(&pos);
                    self.retrogen_resolved.remove(&pos);
                    HolderState::Ready {
                        chunk: {
                            chunk.set_debug_blocks(self.debug);
                            generated = chunk.take_generated_entities();
                            creature_pass = chunk.creature_pass_pending();
                            chunk
                        },
                        persistence: Persistence::Persistent,
                        intent: SaveIntent::Update,
                    }
                }
            },
            ChunkLoadResult::Missing => {
                // Not in the file: a neighbour's retrogen answers from the source (its holder
                // is right here while it generates), it does not wait for this chunk.
                generating(Persistence::Persistent, SaveIntent::Update, None)
            }
            ChunkLoadResult::NotFull(carry) => generating(
                Persistence::Persistent,
                SaveIntent::ReplaceProto,
                Some(carry),
            ),
            ChunkLoadResult::PendingUpgrade(_) | ChunkLoadResult::Refused { .. } => generating(
                Persistence::Volatile(VolatileReason::Refused),
                SaveIntent::Update,
                None,
            ),
            ChunkLoadResult::Corrupt { .. } => generating(
                Persistence::Volatile(VolatileReason::Corrupt),
                SaveIntent::Update,
                None,
            ),
        };
        holder.entities = Some(EntitySlot::from_load(entities, mob_griefing));
        if let Some(slot) = holder.entities.as_mut() {
            slot.adopt_generated(generated);
        }
        holder.generation_spawn_pending = creature_pass;
        if let Some(chunk) = holder.chunk() {
            self.portals.scan(chunk);
        }
        if holder.is_ready() {
            self.push_transition(ChunkTransition::Ready(pos));
            self.adopt_pending_items(pos);
            self.schedule_autosave(pos, now);
            self.queue_lighting(pos);
        } else {
            self.generation.push_back(pos);
        }
        // N1: this position is resolved (or its noise arrived): retrogen chunks waiting for
        // it may run or drop now.
        self.wake_retrogen(pos);
        self.prune_retrogen(pos);
    }

    /// Moves the loaded records of a chunk that became `Ready` into the item store, where they
    /// wait for the game loop's entity store (M10 D9).
    fn adopt_pending_items(&mut self, pos: ChunkPos) {
        if let Some(slot) = self.holders.get_mut(&pos).and_then(|h| h.entities.as_mut()) {
            self.items
                .adopt_records(std::mem::take(&mut slot.pending_records));
        }
    }

    /// An entity save failed (the adapter already logged it), like
    /// [`ChunkManager::on_save_failed`]: `Refused` stops all writes of the slot; after any
    /// other failure it stays dirty so a later save writes it again (`Io`: storage holds the
    /// save; `Encode` and `TooLarge`: nothing older is stored any more).
    pub fn on_entity_save_failed(&mut self, pos: ChunkPos, request: u64, error: &StorageError) {
        let Some(holder) = self.holders.get_mut(&pos) else {
            warn!(
                "Entities of chunk [{}, {}] from a holder that is gone failed to save (request {}): {error}",
                pos.x, pos.z, request
            );
            return;
        };
        if request == 0 || holder.save_requests.entities != request {
            warn!(
                "Entities of chunk [{}, {}] from an earlier holder failed to save (request {}): {error}",
                pos.x, pos.z, request
            );
            return;
        }
        let Some(slot) = holder.entities.as_mut() else {
            return;
        };
        match error.kind {
            StorageErrorKind::Io | StorageErrorKind::Encode | StorageErrorKind::TooLarge => {
                slot.stored_any = true;
                slot.stored_simulated = true;
                slot.generated_unsaved = true;
            }
            StorageErrorKind::Refused => slot.writable = false,
            StorageErrorKind::Shutdown => {}
        }
    }

    /// Saves the entities of the holder at `pos` if they may have changed (see the module
    /// documentation). Returns whether a save was handed to storage.
    fn save_entities(&mut self, pos: ChunkPos, ctx: &ChunkCtx<'_>) -> bool {
        let key = self.key(pos);
        match self.holders.get_mut(&pos) {
            Some(holder) => save_holder_entities(holder, &mut self.items, key, ctx),
            None => false,
        }
    }

    /// The level of the chunk at `pos` for the entities in it (M10 D7): HIDDEN with no `Ready`
    /// holder, TICKING where entities tick (entity ticking, D5, so one tick of movement never
    /// takes an entity into a chunk that is not loaded), TRACKED otherwise.
    pub fn entity_level(&self, pos: ChunkPos) -> Visibility {
        match self.holders.get(&pos) {
            Some(holder) if holder.is_ready() => {
                if self.ticking.is_entity_ticking(&self.holders, pos) {
                    Visibility::Ticking
                } else {
                    Visibility::Tracked
                }
            }
            _ => Visibility::Hidden,
        }
    }

    /// A chunk save failed (the adapter already logged it).
    ///
    /// * `Io`: storage keeps the save and serves it to later loads (G1); the held copy is
    ///   marked dirty again so a later autosave or unload writes it once more.
    /// * `Refused`: the slot must never be written; the chunk becomes `Volatile`.
    /// * `TooLarge`, `Encode`: storage put the older copy aside, so what the game holds is all
    ///   there is. The chunk becomes `Volatile` (no autosave repeats the failure) and dirty: it
    ///   is tried once more when it unloads or the server stops.
    /// * `Shutdown`: nothing to do.
    ///
    /// The entities in a chunk whose save failed are still saved
    /// ([`ChunkHolder::saves_entities`]). A chunk that is `Volatile` already keeps its reason:
    /// the failure is of a save made before it was loaded again.
    pub fn on_save_failed(&mut self, pos: ChunkPos, request: u64, error: &StorageError) {
        let Some(holder) = self.holders.get_mut(&pos) else {
            warn!(
                "Chunk [{}, {}] from a holder that is gone failed to save (request {}): {error}",
                pos.x, pos.z, request
            );
            return;
        };
        if request == 0 || holder.save_requests.chunk != request {
            warn!(
                "Chunk [{}, {}] from an earlier holder failed to save (request {}): {error}",
                pos.x, pos.z, request
            );
            return;
        }
        let HolderState::Ready {
            chunk, persistence, ..
        } = &mut holder.state
        else {
            return;
        };
        if *persistence != Persistence::Persistent {
            return;
        }
        match error.kind {
            StorageErrorKind::Io => chunk.mark_unsaved(),
            StorageErrorKind::Refused => {
                *persistence = Persistence::Volatile(VolatileReason::SaveRefused);
            }
            StorageErrorKind::TooLarge => {
                *persistence = Persistence::Volatile(VolatileReason::SaveTooLarge);
                chunk.mark_unsaved();
            }
            StorageErrorKind::Encode => {
                *persistence = Persistence::Volatile(VolatileReason::SaveFailed);
                chunk.mark_unsaved();
            }
            StorageErrorKind::Shutdown => {}
        }
    }

    /// A POI write failed: it counts only for the holder that issued that save. A failure of a
    /// holder that is gone (or of an earlier holder at the same position) is only logged.
    pub fn on_poi_save_failed(&mut self, pos: ChunkPos, request: u64, error: &StorageError) {
        let matches = self
            .holders
            .get(&pos)
            .is_some_and(|holder| request != 0 && holder.save_requests.poi == request);
        if !matches {
            warn!(
                "Points of interest of chunk [{}, {}] from a holder that is gone failed to save (request {}): {error}",
                pos.x, pos.z, request
            );
            return;
        }
        self.poi.on_save_failed(pos, error);
    }

    /// Records the request number of a POI invalidation the caller handed to storage for the
    /// holder at `pos`, when one is loaded.
    pub(in crate::game) fn note_poi_request(&mut self, pos: ChunkPos, request: u64) {
        if let Some(holder) = self.holders.get_mut(&pos) {
            holder.save_requests.poi = request;
        }
    }

    /// Generates chunks whose stored copy was missing, unfinished or unreadable (R78), at
    /// most `max_generations_per_tick` per tick: on the tick thread, or, with a generation
    /// pool, handed to the workers (the chunks arrive in [`ChunkManager::on_generated`]).
    #[allow(
        clippy::too_many_lines,
        reason = "the ordered generation steps of one request, one after the other"
    )]
    fn run_generation(&mut self, now: u64, ctx: &ChunkCtx<'_>, stats: &mut ChunkTickStats) {
        let mut budget = self.tuning.max_generations_per_tick;
        while budget > 0 {
            let Some(pos) = self.generation.pop_front() else {
                break;
            };
            // A stale entry (the holder was unloaded, or unloaded and re-created and already
            // generated) is skipped.
            let Some(holder) = self
                .holders
                .get_mut(&pos)
                .filter(|h| matches!(h.state, HolderState::Generating { .. }))
            else {
                continue;
            };
            let HolderState::Generating {
                persistence,
                intent,
                carry,
                retrogen,
            } = std::mem::replace(&mut holder.state, HolderState::Queued)
            else {
                continue;
            };
            // A stored chunk that only runs its biomes keeps the persistence of its load:
            // what players built there is saved.
            let persistence = if persistence == Persistence::Persistent
                && !ctx.generator.persistent()
                && retrogen.is_none()
            {
                Persistence::Volatile(VolatileReason::NotReproducible)
            } else {
                persistence
            };
            budget -= 1;
            if let Some(pending) = retrogen {
                match self.run_retrogen(pos, *pending, ctx, persistence, intent, now, false) {
                    RetrogenOutcome::Finished => stats.generated += 1,
                    RetrogenOutcome::Wait(pending, wait) => {
                        // Wait on the event (a neighbour resolved), not by polling: the
                        // holder is woken when that position changes.
                        match wait {
                            RetrogenWait::Neighbour(at) => self.wait_for_retrogen(pos, at),
                            RetrogenWait::NoStep => {
                                warn!(
                                    "Chunk [{}, {}]: the generator cannot run the 26.4 biomes step; the stored chunk is kept untouched",
                                    pos.x, pos.z
                                );
                            }
                        }
                        if let Some(holder) = self.holders.get_mut(&pos) {
                            holder.state = HolderState::Generating {
                                persistence,
                                intent,
                                carry,
                                retrogen: Some(pending),
                            };
                        }
                    }
                    RetrogenOutcome::Submitted(pending, cancel) => {
                        if let Some(holder) = self.holders.get_mut(&pos) {
                            holder.state = HolderState::GenerationPending {
                                persistence,
                                intent,
                                carry,
                                retrogen: Some(pending),
                                cancel,
                            };
                        }
                    }
                }
                continue;
            }
            if let Some(pool) = self.generation_pool.as_mut() {
                let cancel = pool.submit(ChunkKey::new(self.level, pos), self.dimension);
                if let Some(holder) = self.holders.get_mut(&pos) {
                    holder.state = HolderState::GenerationPending {
                        persistence,
                        intent,
                        carry,
                        retrogen: None,
                        cancel,
                    };
                }
                continue;
            }
            let chunk = ctx.generator.generate(pos, self.dimension);
            stats.generated += 1;
            self.finish_generation(pos, persistence, intent, carry.as_deref(), chunk, now, true);
        }
    }

    /// Wakes the retrogen chunks waiting for `pos`: it just became resolved (a chunk became
    /// ready, its stored noise arrived, or it unloaded). One waiter list is touched, not all.
    fn wake_retrogen(&mut self, pos: ChunkPos) {
        let Some(waiting) = self.retrogen_waiting.remove(&pos) else {
            return;
        };
        for at in waiting {
            // A stale entry: the waiter unloaded, or waits for another position now.
            if self.retrogen_waiting_for.get(&at) != Some(&pos) {
                continue;
            }
            self.retrogen_waiting_for.remove(&at);
            match self.holders.get(&at).map(|h| &h.state) {
                Some(HolderState::Generating {
                    retrogen: Some(_), ..
                }) => self.generation.push_back(at),
                Some(HolderState::Ready { .. }) => self.retrogen_checks.push_back(at),
                _ => {}
            }
        }
    }

    /// Makes `pos` wait for the position `at`, once.
    fn wait_for_retrogen(&mut self, pos: ChunkPos, at: ChunkPos) {
        if self.retrogen_waiting_for.contains_key(&pos) {
            return;
        }
        self.retrogen_waiting_for.insert(pos, at);
        self.retrogen_waiting.entry(at).or_default().push(pos);
    }

    /// Runs the retrogen chunks that were woken: a ready one may drop its kept noise now.
    fn run_retrogen_checks(&mut self) {
        while let Some(pos) = self.retrogen_checks.pop_front() {
            if self.holders.get(&pos).is_some_and(ChunkHolder::is_ready) {
                self.try_finish_retrogen(pos);
            }
        }
    }

    /// Drops the kept noise and the record of a ready retrogen chunk once every neighbour has
    /// run its step, is finished, or is not in the file. A neighbour not loaded yet is read
    /// once (a probe) so its status is known; the chunk waits for it meanwhile.
    fn try_finish_retrogen(&mut self, pos: ChunkPos) {
        if !self.retrogen_noise.get(&pos).is_some_and(|n| n.stepped) {
            return;
        }
        let mut wait = None;
        let mut read = None;
        'neighbours: for dz in -1..=1 {
            for dx in -1..=1 {
                let at = ChunkPos::new(pos.x + dx, pos.z + dz);
                if at == pos {
                    continue;
                }
                if let Some(noise) = self.retrogen_noise.get(&at) {
                    if !noise.stepped {
                        wait = Some(at);
                        break 'neighbours;
                    }
                    continue;
                }
                if self.retrogen_resolved.contains(&at) {
                    continue;
                }
                // Finished, or generated in this session: the source answers.
                let source_answers = matches!(
                    self.holders.get(&at).map(|h| &h.state),
                    Some(
                        HolderState::Ready { .. } | HolderState::Generating { retrogen: None, .. },
                    )
                );
                if !source_answers {
                    if !self.holders.contains_key(&at) {
                        read = Some(at);
                    }
                    wait = Some(at);
                    break 'neighbours;
                }
            }
        }
        if let Some(at) = read {
            self.read_once(at);
        }
        if let Some(at) = wait {
            self.wait_for_retrogen(pos, at);
            return;
        }
        // Every neighbour is done: the noise and the record go, the chunk saves as full.
        if let Some(HolderState::Ready { chunk, .. }) =
            self.holders.get_mut(&pos).map(|h| &mut h.state)
        {
            retrogen::finish(chunk);
            chunk.mark_unsaved();
        }
        self.retrogen_noise.remove(&pos);
        self.retrogen_resolved.insert(pos);
        self.prune_retrogen(pos);
    }

    /// Whether a position has retrogen work that may still ask its neighbours for an answer.
    fn retrogen_active(&self, pos: ChunkPos) -> bool {
        match self.holders.get(&pos).map(|holder| &holder.state) {
            Some(
                HolderState::Generating {
                    retrogen: Some(_), ..
                }
                | HolderState::GenerationPending {
                    retrogen: Some(_), ..
                },
            ) => true,
            Some(HolderState::Ready { .. }) => self
                .retrogen_noise
                .get(&pos)
                .is_some_and(|noise| noise.stepped),
            _ => false,
        }
    }

    /// Releases retrogen bookkeeping no loaded or waiting chunk can ask any more: the noise
    /// and remembered source answers of positions outside every active chunk's 3 x 3, and
    /// waiting entries of chunks that no longer wait. With no active retrogen chunk (every
    /// 26.3 world and most 26.4 chunks) nothing at all is kept.
    fn retrogen_bookkeeping_empty(&self) -> bool {
        self.retrogen_noise.is_empty()
            && self.retrogen_resolved.is_empty()
            && self.retrogen_waiting.is_empty()
            && self.retrogen_waiting_for.is_empty()
            && self.retrogen_checks.is_empty()
    }

    /// Whether the bookkeeping entry at `at` may still answer an active chunk: one of the
    /// 3 x 3 around it is active (the radius of the biomes step's neighbour reads).
    fn retrogen_needed(&mut self, at: ChunkPos) -> bool {
        for dz in -1..=1 {
            for dx in -1..=1 {
                #[cfg(test)]
                {
                    self.retrogen_prune_steps += 1;
                }
                if self.retrogen_active(ChunkPos::new(at.x + dx, at.z + dz)) {
                    return true;
                }
            }
        }
        false
    }

    /// Drops a chunk's wait for a neighbour, from both the waiter map and its target's list.
    fn forget_waiter(&mut self, waiter: ChunkPos) {
        let Some(target) = self.retrogen_waiting_for.remove(&waiter) else {
            return;
        };
        let empty = self
            .retrogen_waiting
            .get_mut(&target)
            .is_some_and(|waiting| {
                waiting.retain(|at| *at != waiter);
                waiting.is_empty()
            });
        if empty {
            self.retrogen_waiting.remove(&target);
        }
    }

    /// Releases retrogen bookkeeping that the change at `changed` left behind: with the five
    /// collections empty nothing is walked at all (every 26.3 world and every finished 26.4
    /// world); otherwise only the 3 x 3 around `changed` can have stopped being needed. The
    /// cost per load and unload is therefore constant, however many chunks are loaded.
    fn prune_retrogen(&mut self, changed: ChunkPos) {
        if self.retrogen_bookkeeping_empty() {
            return;
        }
        #[cfg(test)]
        {
            self.retrogen_prune_steps += 1;
        }
        for dz in -1..=1 {
            for dx in -1..=1 {
                #[cfg(test)]
                {
                    self.retrogen_prune_steps += 1;
                }
                let at = ChunkPos::new(changed.x + dx, changed.z + dz);
                if !self.retrogen_needed(at) {
                    self.retrogen_noise.remove(&at);
                    self.retrogen_resolved.remove(&at);
                }
                if self.retrogen_waiting_for.contains_key(&at) && !self.retrogen_active(at) {
                    self.forget_waiter(at);
                }
            }
        }
    }

    /// Runs the 26.4 biomes step of a pending retrogen: from the stored noise biomes of the
    /// chunk and of its eight neighbours. A neighbour answers its stored noise if it has one
    /// (it is pending too, or already ran: the noise stays while a neighbour still owes it),
    /// and the generator's source otherwise (a finished chunk, one generated in this session,
    /// or one not in the file), as the official resolver reads a neighbour that has no noise
    /// chunk left. A neighbour not loaded yet is read first. The chunk's content is kept.
    ///
    /// The step runs on the generation workers when the level has a pool, else here. Its
    /// result is kept in the kept form at `features` (block biomes written, noise and record
    /// kept) while a neighbour still owes the step: its noise must answer them, or the result
    /// would depend on the load order. With every neighbour done, the noise and the record
    /// are dropped and the chunk saves as full.
    #[allow(
        clippy::too_many_arguments,
        reason = "the holder's own fields and the read's mode, as run_generation passes them"
    )]
    fn run_retrogen(
        &mut self,
        pos: ChunkPos,
        pending: RetrogenPending,
        ctx: &ChunkCtx<'_>,
        persistence: Persistence,
        intent: SaveIntent,
        now: u64,
        blocking: bool,
    ) -> RetrogenOutcome {
        let dimension = self.dimension;
        let low = pending.chunk.min_section_y();
        let Ok(count) = i32::try_from(pending.chunk.sections().len()) else {
            return RetrogenOutcome::Wait(Box::new(pending), RetrogenWait::NoStep);
        };
        let sections = low..low + count;
        let answers = match self.plan_retrogen(pos) {
            Ok(answers) => answers,
            Err(wait) => return RetrogenOutcome::Wait(Box::new(pending), wait),
        };
        if let Some(pool) = self.generation_pool.as_mut() {
            if blocking {
                // The official blocking getChunk: the step runs on its turn and answers here.
                let values = pool.submit_retrogen_blocking(
                    ChunkKey::new(self.level, pos),
                    dimension,
                    sections,
                    answers,
                );
                match values {
                    Some(values) => {
                        let mut chunk = *pending.chunk;
                        for (index, values) in values.into_iter().enumerate() {
                            chunk.set_section_block_biomes(index, &values);
                        }
                        self.complete_retrogen(pos, chunk, persistence, intent, now);
                        return RetrogenOutcome::Finished;
                    }
                    None => return RetrogenOutcome::Wait(Box::new(pending), RetrogenWait::NoStep),
                }
            }
            let cancel =
                pool.submit_retrogen(ChunkKey::new(self.level, pos), dimension, sections, answers);
            return RetrogenOutcome::Submitted(Box::new(pending), cancel);
        }
        let stored_noise = |x: i32, y: i32, z: i32| {
            let at = ChunkPos::new(x >> 2, z >> 2);
            let cells = answers.get(&at)?.as_ref()?;
            let index = usize::try_from(y - low * 4).ok()?;
            let section = cells.get(index >> 2)?;
            let cell = plank_world::ContainerKind::Biomes.index(
                usize::try_from(x & 3).ok()?,
                usize::try_from(y & 3).ok()?,
                usize::try_from(z & 3).ok()?,
            );
            section.get(cell).copied()
        };
        // Every neighbour without stored noise answers from the generator's source, also a
        // finished one: the official server never makes a chunk full before its neighbours
        // ran the biomes step, so a full neighbour can only be one Plank generated (or a
        // hand-mixed world, see docs/known-differences.md), and the source is what the
        // session that generated it answered.
        let finished = |_: i32, _: i32| None;
        let Some(values) = ctx.generator.upscale_retrogen_biomes(
            pos,
            dimension,
            sections,
            &stored_noise,
            &finished,
        ) else {
            return RetrogenOutcome::Wait(Box::new(pending), RetrogenWait::NoStep);
        };
        // The chunk moves into the result; it is not cloned.
        let mut chunk = *pending.chunk;
        for (index, values) in values.into_iter().enumerate() {
            chunk.set_section_block_biomes(index, &values);
        }
        self.complete_retrogen(pos, chunk, persistence, intent, now);
        RetrogenOutcome::Finished
    }

    /// Classifies the eight neighbours of the retrogen at `pos`: their stored noise, or the
    /// source. A neighbour not loaded yet is read once (without keeping it) and waited for.
    fn plan_retrogen(
        &mut self,
        pos: ChunkPos,
    ) -> Result<FxHashMap<ChunkPos, Option<NoiseBiomes>>, RetrogenWait> {
        let mut answers = FxHashMap::default();
        for dz in -1..=1 {
            for dx in -1..=1 {
                let at = ChunkPos::new(pos.x + dx, pos.z + dz);
                let answer = if let Some(noise) = self.retrogen_noise.get(&at) {
                    Some(std::sync::Arc::clone(&noise.noise))
                } else if self.retrogen_resolved.contains(&at) {
                    None
                } else {
                    let source_answers = matches!(
                        self.holders.get(&at).map(|h| &h.state),
                        Some(
                            HolderState::Ready { .. }
                                | HolderState::Generating { retrogen: None, .. },
                        )
                    );
                    if !source_answers {
                        // Nobody holds it: read it once, without keeping it, so its
                        // stored noise (or absence) answers this step too.
                        if !self.holders.contains_key(&at) {
                            self.read_once(at);
                        }
                        return Err(RetrogenWait::Neighbour(at));
                    }
                    None
                };
                answers.insert(at, answer);
            }
        }
        Ok(answers)
    }

    /// Writes a ran step into its holder in the official kept form, then runs the same
    /// neighbour check as every ready retrogen chunk: the noise and record stay while a
    /// neighbour still owes its step, and go when all eight are done.
    fn complete_retrogen(
        &mut self,
        pos: ChunkPos,
        mut chunk: Chunk,
        persistence: Persistence,
        intent: SaveIntent,
        now: u64,
    ) {
        if let Some(stored) = self.retrogen_noise.get_mut(&pos) {
            stored.stepped = true;
        }
        retrogen::step_done(&mut chunk);
        chunk.mark_unsaved();
        // A chunk stored at `light` still owes its creature pass.
        let creature_pass = chunk.creature_pass_pending();
        self.finish_generation(pos, persistence, intent, None, chunk, now, creature_pass);
        self.retrogen_checks.push_back(pos);
        self.run_retrogen_checks();
    }

    /// A worker finished the 26.4 biomes step of the stored chunk at `pos`: its values are
    /// written into the waiting chunk (or the chunk stays protected when the generator has no
    /// step).
    pub fn on_retrogen_upscaled(
        &mut self,
        pos: ChunkPos,
        request: u64,
        values: Option<Vec<Vec<u32>>>,
        now: u64,
    ) {
        let Some(holder) = self.holders.get_mut(&pos) else {
            return;
        };
        if !matches!(
            &holder.state,
            HolderState::GenerationPending {
                retrogen: Some(_),
                cancel,
                ..
            } if cancel.request() == request
        ) {
            return;
        }
        let HolderState::GenerationPending {
            persistence,
            intent,
            carry,
            retrogen: Some(pending),
            ..
        } = std::mem::replace(&mut holder.state, HolderState::Queued)
        else {
            return;
        };
        let Some(values) = values else {
            warn!(
                "Chunk [{}, {}]: the generator cannot run the 26.4 biomes step; the stored chunk is kept untouched",
                pos.x, pos.z
            );
            if let Some(holder) = self.holders.get_mut(&pos) {
                holder.state = HolderState::Generating {
                    persistence,
                    intent,
                    carry,
                    retrogen: Some(pending),
                };
            }
            return;
        };
        let mut chunk = *pending.chunk;
        for (index, values) in values.into_iter().enumerate() {
            chunk.set_section_block_biomes(index, &values);
        }
        self.complete_retrogen(pos, chunk, persistence, intent, now);
    }

    /// A worker finished generating the chunk at `pos` (`None`: the generator failed and
    /// logged it). A holder that is not waiting for it (it unloaded, or was unloaded and
    /// re-created and already served) drops the result.
    pub fn on_generated(
        &mut self,
        pos: ChunkPos,
        request: u64,
        chunk: Option<Box<Chunk>>,
        now: u64,
    ) {
        let Some(holder) = self.holders.get_mut(&pos) else {
            return;
        };
        if !matches!(
            &holder.state,
            HolderState::GenerationPending {
                retrogen: None,
                cancel,
                ..
            } if cancel.request() == request
        ) {
            return;
        }
        let HolderState::GenerationPending {
            persistence,
            intent,
            carry,
            ..
        } = std::mem::replace(&mut holder.state, HolderState::Queued)
        else {
            return;
        };
        match chunk {
            Some(chunk) => {
                self.finish_generation(
                    pos,
                    persistence,
                    intent,
                    carry.as_deref(),
                    *chunk,
                    now,
                    true,
                );
            }
            None => {
                // Nothing to serve: the position is dropped and wanted again only when a
                // player's tickets ask for it again.
                self.holders.remove(&pos);
            }
        }
    }

    /// Makes a generated chunk the holder's `Ready` chunk.
    #[allow(
        clippy::too_many_arguments,
        reason = "the holder's generation facts, as the load handed them over"
    )]
    fn finish_generation(
        &mut self,
        pos: ChunkPos,
        persistence: Persistence,
        intent: SaveIntent,
        carry: Option<&ProtoCarry>,
        mut chunk: Chunk,
        now: u64,
        creature_pass: bool,
    ) {
        if let Some(carry) = carry
            && persistence == Persistence::Persistent
        {
            // R19: the replacement keeps the proto's structure starts and inhabited time.
            chunk.adopt_proto(carry);
        }
        let Some(holder) = self.holders.get_mut(&pos) else {
            return;
        };
        // M12 layer 7: what the generator spawned into the chunk joins its entity slot.
        let generated = chunk.take_generated_entities();
        if let Some(slot) = holder.entities.as_mut() {
            slot.adopt_generated(generated);
        }
        chunk.set_debug_blocks(self.debug);
        self.portals.scan(&chunk);
        // Vanilla's `SPAWN` status runs for generated chunks only, and for a stored chunk that
        // never reached it; until it runs the chunk is stored at `light`, as vanilla does (R25).
        // A retrogen chunk runs no step after the biomes but a pass it still owed.
        chunk.set_creature_pass_pending(creature_pass);
        holder.generation_spawn_pending = creature_pass;
        holder.state = HolderState::Ready {
            chunk: Box::new(chunk),
            persistence,
            intent,
        };
        self.wake_retrogen(pos);
        self.push_transition(ChunkTransition::Ready(pos));
        self.adopt_pending_items(pos);
        self.schedule_autosave(pos, now);
        self.queue_lighting(pos);
    }

    /// Turns chunk autosave on or off (`MinecraftServer.setAutoSave`); `false` when it already
    /// was in that state. Chunks due meanwhile are saved by the first autosave after it is
    /// turned back on.
    pub fn set_autosave(&mut self, enabled: bool) -> bool {
        let changed = self.autosave != enabled;
        self.autosave = enabled;
        changed
    }

    /// Whether chunk autosave is on ([`ChunkManager::set_autosave`]).
    pub fn autosave_on(&self) -> bool {
        self.autosave
    }

    /// Hands every dirty persistent chunk to storage, keeping it loaded (`/save-all`, which
    /// saves even while autosave is off), and the entities and points of interest that may have
    /// changed. Returns how many chunks were saved.
    pub fn save_dirty(&mut self, ctx: &ChunkCtx<'_>) -> usize {
        self.poi.write_released(ctx.storage);
        let mut all: Vec<ChunkPos> = self.holders.keys().copied().collect();
        all.sort_unstable();
        for pos in all {
            self.save_entities(pos, ctx);
            // The chunk itself may be unchanged while a ticket was taken or given back.
            if self.is_persistent(pos)
                && let Some(request) = self.poi.save_poi(ctx.storage, self.key(pos))
                && let Some(holder) = self.holders.get_mut(&pos)
            {
                holder.save_requests.poi = request;
            }
        }
        let level = self.level;
        let mut dirty: Vec<ChunkPos> = self
            .holders
            .iter()
            .filter(|(_, h)| needs_save(&h.state, ctx.game_time))
            .map(|(pos, _)| *pos)
            .collect();
        dirty.sort_unstable();
        for pos in &dirty {
            let mut request = None;
            if let Some(HolderState::Ready { chunk, intent, .. }) =
                self.holders.get_mut(pos).map(|h| &mut h.state)
            {
                let key = ChunkKey::new(level, *pos);
                request = Some(ctx.storage.save_chunk(
                    key,
                    ChunkSave {
                        chunk: chunk.clone(),
                        game_time: ctx.game_time,
                        intent: *intent,
                    },
                ));
                chunk.mark_saved_at(ctx.game_time);
            }
            if let Some(request) = request
                && let Some(holder) = self.holders.get_mut(pos)
            {
                holder.save_requests.chunk = request;
            }
        }
        dirty.len()
    }

    /// Hands every dirty persistent chunk to storage, moving it out of its holder (the
    /// shutdown save), after the entities that may have changed (their slots are closed:
    /// nothing is written again). Returns how many chunks were saved; a second call saves
    /// nothing.
    pub fn save_all(&mut self, ctx: &ChunkCtx<'_>) -> usize {
        self.poi.write_released(ctx.storage);
        let mut all: Vec<ChunkPos> = self.holders.keys().copied().collect();
        all.sort_unstable();
        for pos in all {
            self.save_entities(pos, ctx);
            // M11e BR: every chunk's dirty POI sections are flushed too (the chunk itself
            // may be clean while a bed ticket changed).
            let key = self.key(pos);
            if self.is_persistent(pos)
                && let Some(request) = self.poi.save_poi(ctx.storage, key)
                && let Some(holder) = self.holders.get_mut(&pos)
            {
                holder.save_requests.poi = request;
            }
            if let Some(slot) = self.holders.get_mut(&pos).and_then(|h| h.entities.as_mut()) {
                slot.writable = false;
            }
        }
        self.write_unloaded_records(ctx);
        let mut dirty: Vec<ChunkPos> = self
            .holders
            .iter()
            .filter(|(_, h)| needs_save(&h.state, ctx.game_time))
            .map(|(pos, _)| *pos)
            .collect();
        dirty.sort_unstable();
        for pos in &dirty {
            if let Some(holder) = self.holders.remove(pos) {
                self.save_moved(*pos, holder.state, ctx);
            }
        }
        dirty.len()
    }

    /// Hands a `Ready` state's chunk to storage (callers checked [`needs_save`]).
    fn save_moved(&mut self, pos: ChunkPos, state: HolderState, ctx: &ChunkCtx<'_>) {
        if let HolderState::Ready { chunk, intent, .. } = state {
            let key = self.key(pos);
            ctx.storage.save_chunk(
                key,
                ChunkSave {
                    chunk,
                    game_time: ctx.game_time,
                    intent,
                },
            );
            self.poi.save_poi(ctx.storage, key);
        }
    }

    /// Asks for the chunk at `pos` to be read into the portal index (M12 Q2): `true` when it
    /// already is; otherwise a holder that is not there yet is created as a probe (loaded
    /// within the global in-flight cap, read and dropped unless something else wants it).
    pub(in crate::game) fn probe(&mut self, pos: ChunkPos) -> bool {
        if self.portals.is_scanned(pos) {
            return true;
        }
        self.read_once(pos);
        false
    }

    /// Reads the chunk at `pos` once and drops it, unless it is there or on its way already.
    fn read_once(&mut self, pos: ChunkPos) {
        if !self.holders.contains_key(&pos) {
            let epoch = self.epoch();
            let mut holder = ChunkHolder::queued(epoch);
            holder.probe = true;
            self.holders.insert(pos, holder);
            self.probes.push_back(pos);
        }
    }

    /// `Villager.releasePoi` in this level: at once when the records are loaded, else as soon
    /// as they are. Vanilla reads them from disk at once; here the chunk is read for it.
    pub(in crate::game) fn release_poi(&mut self, claim: PoiClaim) {
        if !claim.release_in(self.poi.manager_mut()) {
            self.poi.release_when_loaded(claim);
            self.read_once(claim.pos.chunk());
        }
    }

    /// Issues the probes' loads within the global in-flight cap (M12 Q2).
    fn issue_probe_loads(&mut self, storage: &dyn WorldStorage) -> u32 {
        let mut issued = 0;
        while self.in_flight < self.tuning.max_in_flight_chunk_loads {
            let Some(pos) = self.probes.pop_front() else {
                break;
            };
            if self.issue_load(pos, storage) {
                issued += 1;
            }
        }
        issued
    }

    /// Whether the chunk at `pos` is `Ready` and saved: what storage has for it (its points of
    /// interest too) belongs to the chunk that is shown.
    pub(in crate::game) fn is_persistent(&self, pos: ChunkPos) -> bool {
        self.holders
            .get(&pos)
            .is_some_and(ChunkHolder::is_persistent)
    }

    /// Whether the holder at `pos` is `Ready`.
    pub(in crate::game) fn is_ready(&self, pos: ChunkPos) -> bool {
        self.holders.get(&pos).is_some_and(ChunkHolder::is_ready)
    }

    /// The chunk at `pos`, when it is `Ready`.
    pub fn get(&self, pos: ChunkPos) -> Option<&Chunk> {
        self.holders.get(&pos).and_then(ChunkHolder::chunk)
    }

    /// Whether the chunk at `pos` is loaded the way vanilla's `Level.hasChunkAt` means it: it
    /// is `Ready` and a ticket holds it. A chunk nothing holds any more (waiting for its
    /// delayed unload, R74) has already left vanilla's full status, so commands that need a
    /// loaded position (`getLoadedBlockPos`) refuse it.
    pub fn is_held(&self, pos: ChunkPos) -> bool {
        self.holders
            .get(&pos)
            .is_some_and(|holder| holder.refs > 0 && holder.is_ready())
    }

    /// The chunk at `pos`, mutable, when it is `Ready` (block edits through `BlockWorld`).
    pub fn get_mut(&mut self, pos: ChunkPos) -> Option<&mut Chunk> {
        match &mut self.holders.get_mut(&pos)?.state {
            HolderState::Ready { chunk, .. } => Some(chunk),
            _ => None,
        }
    }

    /// Reads the chunk at `pos` on this thread. A load already in flight is read again, and
    /// its own completion is dropped when it arrives; a queued or absent position starts one
    /// here.
    fn load_now(
        &mut self,
        pos: ChunkPos,
        storage: &dyn WorldStorage,
        now: u64,
        mob_griefing: bool,
    ) {
        let was_loading = matches!(
            self.holders.get(&pos).map(|holder| &holder.state),
            Some(HolderState::Loading { .. })
        );
        if !was_loading {
            let epoch = self.epoch();
            let holder = self
                .holders
                .entry(pos)
                .or_insert_with(|| ChunkHolder::queued(epoch));
            holder.state = HolderState::Loading { doomed: false };
            self.in_flight += 1;
        }
        // A read for stray records must not drop what is now asked for.
        if self.strays.contains_key(&pos)
            && let Some(holder) = self.holders.get_mut(&pos)
        {
            holder.probe = false;
        }
        let key = ChunkKey::new(self.level, pos);
        let (result, entities, poi) = storage.load_chunk_blocking(key);
        self.on_loaded_with_records(pos, result, entities, poi, now, mob_griefing);
        if was_loading {
            // The in-flight load's completion arrives later with this result.
            self.consumed_loads.insert(pos);
        }
    }

    /// Loads or generates the chunk at `pos` on the spot, for a command that must
    /// read its terrain now (official `ServerLevel.getBlockState` loads or
    /// generates the chunk it reads and blocks until it has it): `true` when the
    /// chunk is `Ready` afterwards. A holder already on its way (a player's
    /// load, a generation, or a retrogen step) is waited for the same
    /// official way, one position at a time: only this holder (and the
    /// neighbours a retrogen step reads) advances, never the whole tick
    /// pipeline (no unloads, lighting or autosave run inside a command). The
    /// ensured chunk carries no ticket, so it unloads on the usual delay unless
    /// a player's tickets take it meanwhile.
    pub(in crate::game) fn ensure_ready(
        &mut self,
        pos: ChunkPos,
        storage: &dyn WorldStorage,
        generator: &dyn ChunkGenerator,
        now: u64,
        mob_griefing: bool,
    ) -> bool {
        if self.get(pos).is_some() {
            return true;
        }
        for _ in 0..MAX_ENSURE_STEPS {
            if self.ensure_step(pos, storage, generator, now, 0, mob_griefing) {
                if self
                    .holders
                    .get(&pos)
                    .is_some_and(|holder| holder.refs == 0)
                {
                    self.schedule_ensured_unload(pos, now);
                }
                return true;
            }
        }
        false
    }

    /// One blocking step of the official `getChunk` at `pos`: read it if it is absent,
    /// queued or loading, then run the generation (or 26.4 biomes step) it owes. A
    /// retrogen step that waits for a neighbour has that neighbour brought in first,
    /// like the official read. `depth` bounds the neighbours' own waits. Whether `pos`
    /// is `Ready` now.
    fn ensure_step(
        &mut self,
        pos: ChunkPos,
        storage: &dyn WorldStorage,
        generator: &dyn ChunkGenerator,
        now: u64,
        depth: usize,
        mob_griefing: bool,
    ) -> bool {
        if self.get(pos).is_some() {
            return true;
        }
        if depth > MAX_ENSURE_DEPTH {
            return false;
        }
        // A retrogen chunk waiting for a neighbour: bring the neighbour in, then let the
        // step plan again (it re-waits if the neighbour is still not resolved).
        if let Some(at) = self.retrogen_waiting_for.get(&pos).copied() {
            if !self.ensure_step(at, storage, generator, now, depth + 1, mob_griefing) {
                return false;
            }
            self.forget_waiter(pos);
        }
        let step = match self.holders.get(&pos).map(|holder| &holder.state) {
            None | Some(HolderState::Queued | HolderState::Loading { .. }) => EnsureStep::Load,
            Some(HolderState::Ready { .. }) => return true,
            Some(HolderState::Generating {
                persistence,
                intent,
                carry,
                retrogen,
            }) => EnsureStep::Generate {
                persistence: *persistence,
                intent: *intent,
                carry: carry.clone(),
                retrogen: retrogen.clone(),
            },
            Some(HolderState::GenerationPending {
                persistence,
                intent,
                carry,
                retrogen,
                cancel,
            }) => {
                // The worker's result comes back through the inbox, which a command cannot
                // read: cancel it (its ordered turn still runs, making nothing) and run the
                // work here instead.
                cancel.cancel();
                EnsureStep::Generate {
                    persistence: *persistence,
                    intent: *intent,
                    carry: carry.clone(),
                    retrogen: retrogen.clone(),
                }
            }
        };
        match step {
            EnsureStep::Load => {
                self.load_now(pos, storage, now, mob_griefing);
                self.get(pos).is_some()
            }
            EnsureStep::Generate {
                persistence,
                intent,
                carry,
                retrogen,
            } => {
                if let Some(holder) = self.holders.get_mut(&pos) {
                    holder.state = HolderState::Generating {
                        persistence,
                        intent,
                        carry,
                        retrogen,
                    };
                }
                self.run_generation_now(pos, storage, generator, now);
                self.get(pos).is_some()
            }
        }
    }

    /// Runs the owed generation (or 26.4 biomes step) of `pos` on this thread, through the
    /// pool's turn order when there is one (a blocking submit), like the official blocking
    /// `getChunk`: the rest of the tick's pipeline does not run.
    fn run_generation_now(
        &mut self,
        pos: ChunkPos,
        storage: &dyn WorldStorage,
        generator: &dyn ChunkGenerator,
        now: u64,
    ) {
        self.generation.retain(|at| *at != pos);
        let Some(holder) = self.holders.get_mut(&pos) else {
            return;
        };
        let HolderState::Generating {
            persistence,
            intent,
            carry,
            retrogen,
        } = std::mem::replace(&mut holder.state, HolderState::Queued)
        else {
            return;
        };
        let persistence = if persistence == Persistence::Persistent
            && !generator.persistent()
            && retrogen.is_none()
        {
            Persistence::Volatile(VolatileReason::NotReproducible)
        } else {
            persistence
        };
        let ctx = ChunkCtx {
            storage,
            generator,
            game_time: i64::try_from(now).unwrap_or(i64::MAX),
            entities: None,
        };
        if let Some(pending) = retrogen {
            match self.run_retrogen(pos, *pending, &ctx, persistence, intent, now, true) {
                RetrogenOutcome::Finished => {}
                RetrogenOutcome::Wait(pending, wait) => {
                    match wait {
                        RetrogenWait::Neighbour(at) => self.wait_for_retrogen(pos, at),
                        RetrogenWait::NoStep => {
                            warn!(
                                "Chunk [{}, {}]: the generator cannot run the 26.4 biomes step; the stored chunk is kept untouched",
                                pos.x, pos.z
                            );
                        }
                    }
                    if let Some(holder) = self.holders.get_mut(&pos) {
                        holder.state = HolderState::Generating {
                            persistence,
                            intent,
                            carry,
                            retrogen: Some(pending),
                        };
                    }
                }
                RetrogenOutcome::Submitted(pending, cancel) => {
                    // Not in blocking mode; kept for completeness.
                    if let Some(holder) = self.holders.get_mut(&pos) {
                        holder.state = HolderState::GenerationPending {
                            persistence,
                            intent,
                            carry,
                            retrogen: Some(pending),
                            cancel,
                        };
                    }
                }
            }
            return;
        }
        let chunk = match self.generation_pool.as_mut() {
            Some(pool) => pool.submit_blocking(ChunkKey::new(self.level, pos), self.dimension),
            None => Some(Box::new(generator.generate(pos, self.dimension))),
        };
        if let Some(chunk) = chunk {
            self.finish_generation(
                pos,
                persistence,
                intent,
                carry.as_deref(),
                *chunk,
                now,
                true,
            );
        } else if let Some(holder) = self.holders.get_mut(&pos) {
            holder.state = HolderState::Generating {
                persistence,
                intent,
                carry,
                retrogen: None,
            };
        }
    }

    /// Schedules the delayed unload of a ticketless ensured chunk, as
    /// [`Self::remove_ref`] does when a holder's last ticket goes.
    fn schedule_ensured_unload(&mut self, pos: ChunkPos, now: u64) {
        if let Some(holder) = self.holders.get(&pos)
            && holder.refs == 0
        {
            self.unloads.push_back(Scheduled {
                due: self
                    .unload_time(now)
                    .saturating_add(self.tuning.chunk_unload_delay_ticks),
                pos,
                epoch: holder.unload_epoch,
            });
        }
    }

    /// The level's dimension type.
    pub fn dimension(&self) -> &'static DimensionType {
        self.dimension
    }

    /// Whether the chunk at `pos` may be sent: it and its 8 neighbours are `Ready` (R72) and
    /// lit (M8 D34, Paper's "neighbours generated" send condition), so its light is complete.
    pub fn is_sendable(&self, pos: ChunkPos) -> bool {
        (-1..=1).all(|dx| (-1..=1).all(|dz| self.is_lit(ChunkPos::new(pos.x + dx, pos.z + dz))))
    }

    /// The number of holders, in any state.
    pub fn loaded_count(&self) -> usize {
        self.holders.len()
    }

    /// The state of the holder at `pos`.
    #[cfg(test)]
    pub fn state(&self, pos: ChunkPos) -> Option<&HolderState> {
        self.holders.get(&pos).map(|h| &h.state)
    }

    /// Loads in flight over all players.
    #[cfg(test)]
    pub fn in_flight(&self) -> usize {
        self.in_flight
    }

    /// Loads in flight charged to one player.
    #[cfg(test)]
    pub fn player_in_flight(&self, id: ConnectionId) -> Option<usize> {
        self.players.get(&id).map(|p| p.in_flight)
    }
}

/// Hands a holder's entities to storage if they may have changed: the holder is `Ready` and
/// [saves its entities](ChunkHolder::saves_entities), its slot writable, and it has simulated entities (items or store records) now
/// or had some at the last save. An empty list is saved once (it clears the slot), then never
/// again until something is stored. Returns whether a save was handed to storage.
pub(super) fn save_holder_entities(
    holder: &mut ChunkHolder,
    items: &mut ItemStore,
    key: ChunkKey,
    ctx: &ChunkCtx<'_>,
) -> bool {
    save_holder_entities_with(holder, key, ctx, |pos| {
        items.encode_chunk(pos, ctx.entities)
    })
}

fn save_holder_entities_with(
    holder: &mut ChunkHolder,
    key: ChunkKey,
    ctx: &ChunkCtx<'_>,
    encode: impl FnOnce(ChunkPos) -> Vec<plank_nbt::Compound>,
) -> bool {
    let storage = ctx.storage;
    let saves_entities = holder.saves_entities();
    let Some(slot) = holder.entities.as_mut() else {
        return false;
    };
    if !saves_entities || !slot.writable {
        return false;
    }
    let simulated = encode(key.pos);
    if simulated.is_empty() && !slot.stored_simulated && !slot.generated_unsaved {
        return false;
    }
    slot.generated_unsaved = false;
    let has_simulated = !simulated.is_empty();
    let mut list = slot.opaque.clone();
    list.extend(simulated);
    slot.stored_simulated = has_simulated;
    let request = if list.is_empty() {
        if !slot.stored_any {
            return false;
        }
        slot.stored_any = false;
        storage.save_entities(key, EntitySave::clear())
    } else {
        slot.stored_any = true;
        storage.save_entities(
            key,
            EntitySave {
                entities: list,
                raw: slot.raw.clone(),
            },
        )
    };
    holder.save_requests.entities = request;
    true
}

/// Whether a chunk that leaves the game at `game_time` must be saved: it is dirty (its content
/// changed or its tick lists are dirty: `Chunk::is_unsaved_at`) and persistent, or its last save
/// failed for good.
fn needs_save(state: &HolderState, game_time: i64) -> bool {
    matches!(
        state,
        HolderState::Ready {
            chunk,
            persistence: Persistence::Persistent
                | Persistence::Volatile(
                    VolatileReason::SaveTooLarge | VolatileReason::SaveFailed
                ),
            ..
        } if chunk.is_unsaved_at(game_time)
    )
}

#[cfg(test)]
mod kept_tests;
#[cfg(test)]
mod tests;
