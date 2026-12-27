//! Block-entity tickers (M9 design D9, TK §1.9): one list in insertion order, run in phase 6b′
//! ([`super::level::block_entities`]).
//!
//! Vanilla keeps one ticker wrapper per position (`LevelChunk.tickersInLevel`) in the level's
//! list (`Level.blockEntityTickers`):
//!
//! * a ticker added during the pass waits in a pending list appended at the start of the next
//!   pass; one added elsewhere is appended at once;
//! * a block entity replaced by another ticking one rebinds the wrapper, which keeps its place
//!   in the list ([`BlockEntityTickers::add`]);
//! * a removed block entity, or one replaced by a non-ticking one, rebinds the wrapper to
//!   nothing: it is dropped when the pass reaches it ([`BlockEntityTickers::remove`],
//!   [`BlockEntityTickers::update`]); so is every ticker of an unloading chunk;
//! * a ticker runs only while its chunk is block ticking and its block entity type is valid
//!   for the block there (vanilla logs a warning once otherwise); the application runs the
//!   phase only while the game runs normally.
//!
//! The raw block-entity mutators keep the list current (the same contract as the live store's
//! invalidation, D15): `put_block_entity` calls [`BlockEntityTickers::update`] with the new
//! entity's type and `take_block_entity` calls [`BlockEntityTickers::remove`]. Block entities
//! present when a chunk loads join at 5b through [`BlockEntityTickers::add_chunk`] in the
//! order of vanilla's chunk map ([`load_order`]); placed ones append.
//!
//! Ticking kinds in M9: `minecraft:piston` (moving pistons, R6) and `minecraft:crafter` (R8).
//! M9b (design D24) adds furnaces, smokers, blast furnaces, brewing stands, campfires (one
//! ticker whether lit or not: vanilla rebinds its wrapper in place, so the position in the
//! list is the same), hoppers, daylight detectors (only with sky light), jukeboxes (only while
//! `has_record`), end gateways and shulker boxes. Whether a block entity ticks is [`ticks`]'s
//! answer for its type, its block state and the level's [`Environment`]; a state change that
//! keeps the block entity asks again (`updateBlockEntityTicker`, from `set_block`).
//! [`dispatch`] routes every kind to its ticker.
//!
//! # The order at load (M9b D24, spike S1b)
//!
//! A loaded chunk registers its tickers by walking `ChunkAccess.blockEntities`, a fastutil
//! `Object2ObjectOpenHashMap` filled in the order of the saved `block_entities` list: Paper
//! walks it in that map's iteration order ([`fastutil_order`]), not in Java `HashMap` order.
//! The saved list itself is the order `getBlockEntitiesPos` gives, a `java.util.HashSet` of the
//! map's keys ([`saved_list_order`]). Plank keeps a chunk's block entities by position, so
//! [`load_order`] rebuilds the list Paper would have saved (the keys taken in map order from
//! (y, z, x), then put through the `HashSet`) and walks the map that list fills. This
//! reproduces S1b's twelve hoppers across three groups; on a chunk saved in another order
//! (Plank's anvil writer saves (y, z, x)), only keys that collide in the map can come out in
//! another order.

use std::collections::HashMap;
use std::sync::OnceLock;

use plank_types::{BlockPos, ChunkPos};
use plank_world::Chunk;

use super::{BlockWorld, Environment};
use crate::util::java_hash::{BlockPosSet, block_pos_hash};

/// One ticker slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticker {
    /// The block entity's position.
    pub pos: BlockPos,
    /// Its `minecraft:block_entity_type` registry id.
    pub kind: u32,
}

/// Where a position's wrapper sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    List(usize),
    Pending(usize),
}

/// The level's block-entity tickers; see the module documentation.
#[derive(Debug, Clone, Default)]
pub struct BlockEntityTickers {
    /// The wrappers in list order; `None` is a wrapper bound to nothing (removed).
    list: Vec<Option<Ticker>>,
    /// Wrappers added during the pass.
    pending: Vec<Option<Ticker>>,
    /// The live wrapper of each position.
    slots: HashMap<BlockPos, Slot>,
    /// Whether a pass is running (`tickingBlockEntities`).
    ticking: bool,
}

/// The block entity types that have a server ticker (`getTicker` is not null for some state).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TickingKind {
    /// `minecraft:piston` (moving pistons, M9 R6).
    Piston,
    /// `minecraft:crafter` (M9 R8).
    Crafter,
    /// `minecraft:furnace`, `minecraft:smoker` and `minecraft:blast_furnace` (M9b D26).
    Furnace,
    /// `minecraft:brewing_stand` (D28).
    BrewingStand,
    /// `minecraft:campfire`, both campfires (D27).
    Campfire,
    /// `minecraft:hopper` (D29).
    Hopper,
    /// `minecraft:daylight_detector` (D31).
    DaylightDetector,
    /// `minecraft:jukebox` (D35).
    Jukebox,
    /// `minecraft:end_gateway` (D35).
    EndGateway,
    /// `minecraft:shulker_box` (D35).
    ShulkerBox,
    /// `minecraft:bell`: its shake and resonance (M11e BL).
    Bell,
    /// `minecraft:mob_spawner`.
    Spawner,
    /// `minecraft:trial_spawner`.
    TrialSpawner,
    /// `minecraft:beehive` (M11d BE).
    Beehive,
    /// `minecraft:creaking_heart` (M11c2 CK), only while not uprooted.
    CreakingHeart,
    /// `minecraft:sculk_sensor` and `minecraft:calibrated_sculk_sensor` (M11c2 SC).
    SculkSensor,
    /// `minecraft:sculk_shrieker` (M11c2 SC).
    SculkShrieker,
    /// `minecraft:sculk_catalyst` (M11c2 SC).
    SculkCatalyst,
    /// `minecraft:beacon` (V1).
    Beacon,
    /// `minecraft:conduit` (V1).
    Conduit,
    /// `minecraft:vault` (V1).
    Vault,
    /// `minecraft:potent_sulfur`, only while the block is not dry.
    PotentSulfur,
}

/// The ticking kind of the `minecraft:block_entity_type` id `kind`, if it has a ticker.
pub fn ticking_kind(kind: u32) -> Option<TickingKind> {
    static KINDS: OnceLock<Vec<(u32, TickingKind)>> = OnceLock::new();
    KINDS
        .get_or_init(|| {
            use TickingKind as T;
            let registry = plank_data::registry::static_registry("minecraft:block_entity_type");
            [
                ("minecraft:piston", T::Piston),
                ("minecraft:crafter", T::Crafter),
                ("minecraft:furnace", T::Furnace),
                ("minecraft:smoker", T::Furnace),
                ("minecraft:blast_furnace", T::Furnace),
                ("minecraft:brewing_stand", T::BrewingStand),
                ("minecraft:campfire", T::Campfire),
                ("minecraft:hopper", T::Hopper),
                ("minecraft:daylight_detector", T::DaylightDetector),
                ("minecraft:jukebox", T::Jukebox),
                ("minecraft:end_gateway", T::EndGateway),
                ("minecraft:shulker_box", T::ShulkerBox),
                ("minecraft:bell", T::Bell),
                ("minecraft:mob_spawner", T::Spawner),
                ("minecraft:trial_spawner", T::TrialSpawner),
                ("minecraft:beehive", T::Beehive),
                ("minecraft:creaking_heart", T::CreakingHeart),
                ("minecraft:sculk_sensor", T::SculkSensor),
                ("minecraft:calibrated_sculk_sensor", T::SculkSensor),
                ("minecraft:sculk_shrieker", T::SculkShrieker),
                ("minecraft:sculk_catalyst", T::SculkCatalyst),
                ("minecraft:beacon", T::Beacon),
                ("minecraft:conduit", T::Conduit),
                ("minecraft:vault", T::Vault),
                ("minecraft:potent_sulfur", T::PotentSulfur),
            ]
            .into_iter()
            .filter_map(|(name, ticking)| Some((registry?.id_of(name)?, ticking)))
            .collect()
        })
        .iter()
        .find(|(id, _)| *id == kind)
        .map(|&(_, ticking)| ticking)
}

/// Whether a block entity of type `kind` on `state` has a server ticker in `environment`
/// (`getTicker` is not null; M9b D24's predicate): every ticking kind, except that a daylight
/// detector ticks only where the dimension has sky light and a jukebox only while it holds a
/// record (`has_record`), or in 26.4 while it is in playlist mode without one.
pub fn ticks(kind: u32, state: u16, environment: &Environment) -> bool {
    match ticking_kind(kind) {
        None => false,
        Some(TickingKind::DaylightDetector) => crate::redstone::daylight::has_ticker(environment),
        Some(TickingKind::Jukebox) => {
            plank_data::blocks::property_of(state, "has_record") == Some("true")
                || (plank_data::game_data::current() == plank_data::GameVersion::V26_4
                    && plank_data::blocks::property_of(state, "playlist_mode") == Some("true"))
        }
        // A creaking heart ticks only while it is not uprooted (`getTicker`).
        Some(TickingKind::CreakingHeart) => {
            plank_data::blocks::property_of(state, "creaking_heart_state") != Some("uprooted")
        }
        // A dry geyser has no ticker.
        Some(TickingKind::PotentSulfur) => {
            plank_data::blocks::property_of(state, "potent_sulfur_state") != Some("dry")
        }
        Some(_) => true,
    }
}

/// `HashCommon.mix`: the key's hash times the golden ratio, its high half folded into the low
/// half.
const fn fastutil_mix(hash: i32) -> u32 {
    let t = hash.cast_unsigned().wrapping_mul(0x9E37_79B9);
    t ^ (t >> 16)
}

/// The table length of a new fastutil map (default expected size 16, load factor 0.75).
const FASTUTIL_INITIAL_LENGTH: usize = 32;

/// `HashCommon.maxFill(n, 0.75)`: the size past which a map of table length `n` grows.
const fn fastutil_max_fill(n: usize) -> usize {
    let fill = (n * 3).div_ceil(4);
    if fill < n - 1 { fill } else { n - 1 }
}

/// Puts `key` into the open-addressing `table` (linear probing from its mixed hash).
fn fastutil_insert(table: &mut [Option<BlockPos>], key: BlockPos) {
    let mask = table.len() - 1;
    let mut slot = fastutil_mix(block_pos_hash(key)) as usize & mask;
    while table[slot].is_some() {
        slot = (slot + 1) & mask;
    }
    table[slot] = Some(key);
}

/// The iteration order of a fastutil `Object2ObjectOpenHashMap<BlockPos, _>` filled with
/// `keys` in order (distinct keys; a repeated key keeps its first place), as spike S1b
/// observed it: each key in slot `mix(Vec3i.hashCode) & (n − 1)`, a taken slot passing to the
/// next (wrapping); a table of 32 that doubles (`arraySize(size + 1)`) once an insertion
/// finds it holding `maxFill` keys, re-inserting the old slots from the last one down; and an
/// iteration from the last slot down to the first.
pub fn fastutil_order(keys: &[BlockPos]) -> Vec<BlockPos> {
    let mut table: Vec<Option<BlockPos>> = vec![None; FASTUTIL_INITIAL_LENGTH];
    let mut size = 0_usize;
    for &key in keys {
        if table.contains(&Some(key)) {
            continue;
        }
        fastutil_insert(&mut table, key);
        size += 1;
        if size > fastutil_max_fill(table.len()) {
            // `rehash(arraySize(size + 1, 0.75))`.
            let length = ((size + 1) * 4).div_ceil(3).next_power_of_two().max(2);
            let mut grown = vec![None; length];
            for key in table.iter().rev().flatten() {
                fastutil_insert(&mut grown, *key);
            }
            table = grown;
        }
    }
    table.into_iter().rev().flatten().collect()
}

/// The order of the `block_entities` list Paper saves for a chunk whose block entity map
/// iterates as `map_order` (`getBlockEntitiesPos`: the keys put into a fresh
/// `java.util.HashSet`, iterated in its bucket order).
pub fn saved_list_order(map_order: &[BlockPos]) -> Vec<BlockPos> {
    let mut set = BlockPosSet::new();
    for &pos in map_order {
        set.insert(pos);
    }
    set.iter().collect()
}

/// The order in which a loaded chunk's block entities at `positions` (in any order) register
/// their tickers (see the module documentation): the map filled with the saved list Paper
/// would write for them.
pub fn load_order(positions: &[BlockPos]) -> Vec<BlockPos> {
    let mut keys = positions.to_vec();
    keys.sort_by_key(|pos| (pos.y, pos.z, pos.x));
    let saved = saved_list_order(&fastutil_order(&keys));
    fastutil_order(&saved)
}

impl BlockEntityTickers {
    /// No tickers.
    pub fn new() -> Self {
        Self::default()
    }

    fn slot_mut(&mut self, slot: Slot) -> &mut Option<Ticker> {
        match slot {
            Slot::List(i) => &mut self.list[i],
            Slot::Pending(i) => &mut self.pending[i],
        }
    }

    /// Adds the ticker of the block entity at `pos`, or rebinds the wrapper already there (it
    /// keeps its place in the list).
    pub fn add(&mut self, pos: BlockPos, kind: u32) {
        let ticker = Some(Ticker { pos, kind });
        if let Some(&slot) = self.slots.get(&pos) {
            *self.slot_mut(slot) = ticker;
            return;
        }
        let slot = if self.ticking {
            self.pending.push(ticker);
            Slot::Pending(self.pending.len() - 1)
        } else {
            self.list.push(ticker);
            Slot::List(self.list.len() - 1)
        };
        self.slots.insert(pos, slot);
    }

    /// `updateBlockEntityTicker`: the block entity at `pos` is now of type `kind` on `state`;
    /// when it [`ticks`] its ticker is added or rebound, otherwise removed.
    pub fn update(&mut self, pos: BlockPos, kind: u32, state: u16, environment: &Environment) {
        if ticks(kind, state, environment) {
            self.add(pos, kind);
        } else {
            self.remove(pos);
        }
    }

    /// Drops the ticker at `pos` (its block entity was removed): the wrapper is bound to
    /// nothing and leaves the list when the pass reaches it.
    pub fn remove(&mut self, pos: BlockPos) {
        if let Some(slot) = self.slots.remove(&pos) {
            *self.slot_mut(slot) = None;
        }
    }

    /// Adds the tickers of the block entities `chunk` holds that [`ticks`] in `environment`,
    /// in [`load_order`] (5b, when the chunk's block entities join the level: every live block
    /// entity takes its place in the map, the ticking ones register).
    pub fn add_chunk(&mut self, chunk: &Chunk, environment: &Environment) {
        let pos = chunk.pos();
        let mut entities: HashMap<BlockPos, (u32, u16)> = HashMap::new();
        for (local, entity) in chunk.block_entities().live() {
            let state = chunk.block(usize::from(local.x), local.y, usize::from(local.z));
            let block = BlockPos::new(
                pos.min_block_x() + i32::from(local.x),
                local.y,
                pos.min_block_z() + i32::from(local.z),
            );
            entities.insert(block, (entity.kind, state));
        }
        if !entities
            .values()
            .any(|&(kind, state)| ticks(kind, state, environment))
        {
            return;
        }
        let positions: Vec<BlockPos> = entities.keys().copied().collect();
        for block in load_order(&positions) {
            let (kind, state) = entities[&block];
            if ticks(kind, state, environment) {
                self.add(block, kind);
            }
        }
    }

    /// Drops every ticker of `chunk` (it unloads).
    pub fn unload_chunk(&mut self, chunk: ChunkPos) {
        let positions: Vec<BlockPos> = self
            .slots
            .keys()
            .filter(|pos| pos.chunk() == chunk)
            .copied()
            .collect();
        for pos in positions {
            self.remove(pos);
        }
    }

    /// The ticker at `pos`.
    pub fn get(&self, pos: BlockPos) -> Option<Ticker> {
        let slot = *self.slots.get(&pos)?;
        match slot {
            Slot::List(i) => self.list[i],
            Slot::Pending(i) => self.pending[i],
        }
    }

    /// The live tickers in list order, then the pending ones.
    pub fn tickers(&self) -> Vec<Ticker> {
        self.list
            .iter()
            .chain(&self.pending)
            .flatten()
            .copied()
            .collect()
    }

    /// Number of live tickers.
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// Whether there are no live tickers.
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// Starts a pass: the pending wrappers join the list, removed ones leave it. Returns the
    /// list length; indices stay valid until [`Self::end_pass`] (additions wait as pending).
    fn begin_pass(&mut self) -> usize {
        let mut list = std::mem::take(&mut self.list);
        list.append(&mut self.pending);
        list.retain(Option::is_some);
        self.slots = list
            .iter()
            .enumerate()
            .filter_map(|(i, ticker)| ticker.map(|t| (t.pos, Slot::List(i))))
            .collect();
        self.list = list;
        self.ticking = true;
        self.list.len()
    }

    /// The ticker of list position `index`, unless it was removed.
    fn at(&self, index: usize) -> Option<Ticker> {
        self.list.get(index).copied().flatten()
    }

    fn end_pass(&mut self) {
        self.ticking = false;
    }
}

/// `Level.tickBlockEntities` with the M9 tickers ([`dispatch`]).
pub fn run(world: &mut dyn BlockWorld) {
    run_with(world, &mut dispatch);
}

/// `Level.tickBlockEntities` with another dispatch (tests).
pub fn run_with(world: &mut dyn BlockWorld, tick: &mut dyn FnMut(&mut dyn BlockWorld, Ticker)) {
    let count = world.context().tickers.begin_pass();
    // `LevelChunk.isTicking`: nothing ticks outside the world border.
    let border = world.world_border();
    for index in 0..count {
        let Some(ticker) = world.context_ref().tickers.at(index) else {
            continue;
        };
        if !border.is_within_bounds_block(ticker.pos) || !world.is_block_ticking(ticker.pos.chunk())
        {
            continue;
        }
        if !plank_world::is_valid_for(ticker.kind, world.state(ticker.pos)) {
            continue;
        }
        tick(world, ticker);
    }
    world.context().tickers.end_pass();
}

/// Runs one ticker: the moving piston's (R6), the crafter's (R8) or an M9b kind's (D24).
pub fn dispatch(world: &mut dyn BlockWorld, ticker: Ticker) {
    use crate::block_entity::{brewing, campfire, furnace, gateway, hopper, jukebox, shulker};
    let pos = ticker.pos;
    match ticking_kind(ticker.kind) {
        Some(TickingKind::Piston) => crate::piston::moving::ticker(world, pos),
        Some(TickingKind::Crafter) => crate::redstone::crafter::ticker(world, pos),
        Some(TickingKind::Furnace) => furnace::ticker(world, pos),
        Some(TickingKind::BrewingStand) => brewing::ticker(world, pos),
        Some(TickingKind::Campfire) => campfire::ticker(world, pos),
        Some(TickingKind::Hopper) => hopper::ticker(world, pos),
        Some(TickingKind::DaylightDetector) => crate::redstone::daylight::ticker(world, pos),
        Some(TickingKind::Jukebox) => jukebox::ticker(world, pos),
        Some(TickingKind::EndGateway) => gateway::ticker(world, pos),
        Some(TickingKind::ShulkerBox) => shulker::ticker(world, pos),
        Some(TickingKind::Bell) => crate::village::bell::ticker(world, pos),
        Some(TickingKind::Spawner) => crate::block_entity::spawner::ticker(world, pos),
        Some(TickingKind::TrialSpawner) => crate::block_entity::trial_spawner::ticker(world, pos),
        Some(TickingKind::Beehive) => crate::block_entity::beehive::ticker(world, pos),
        Some(TickingKind::CreakingHeart) => {
            crate::block_entity::creaking_heart::ticker(world, pos);
        }
        Some(
            TickingKind::SculkSensor | TickingKind::SculkShrieker | TickingKind::SculkCatalyst,
        ) => crate::block_entity::sculk::ticker(world, pos),
        Some(TickingKind::Beacon) => crate::block_entity::beacon::ticker(world, pos),
        Some(TickingKind::Conduit) => crate::block_entity::conduit::ticker(world, pos),
        Some(TickingKind::Vault) => crate::block_entity::vault::ticker(world, pos),
        Some(TickingKind::PotentSulfur) => crate::block_entity::potent_sulfur::ticker(world, pos),
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::default_state;
    use plank_world::BlockEntity;

    use super::*;
    use crate::world::memory::MemoryWorld;

    fn kind(name: &str) -> u32 {
        plank_data::registry::static_registry("minecraft:block_entity_type")
            .unwrap()
            .id_of(name)
            .unwrap()
    }

    fn state(name: &str) -> u16 {
        default_state(name).unwrap()
    }

    /// One pass; `react` runs inside each tick. Returns the ticked positions.
    fn pass(
        world: &mut MemoryWorld,
        mut react: impl FnMut(&mut dyn BlockWorld, Ticker),
    ) -> Vec<BlockPos> {
        let mut ticked = Vec::new();
        run_with(world, &mut |world, ticker| {
            ticked.push(ticker.pos);
            react(world, ticker);
        });
        ticked
    }

    fn positions(world: &MemoryWorld) -> Vec<BlockPos> {
        world
            .context_ref()
            .tickers
            .tickers()
            .iter()
            .map(|t| t.pos)
            .collect()
    }

    #[test]
    fn tickers_pending_rebind_remove() {
        let piston = kind("minecraft:piston");
        let crafter = kind("minecraft:crafter");
        let moving = state("minecraft:moving_piston");
        let [p1, p2, p3] = [1, 2, 3].map(|x| BlockPos::new(x, 64, 0));
        let p4 = BlockPos::new(17, 64, 0); // another chunk
        let mut world = MemoryWorld::new();
        for pos in [p1, p2, p3, p4] {
            world.put(pos, moving);
        }
        world.context().tickers.add(p1, piston);
        world.context().tickers.add(p2, piston);

        // Added during the pass: pending until the next one.
        let ticked = pass(&mut world, |world, ticker| {
            if ticker.pos == p1 {
                world.context().tickers.add(p3, piston);
            }
        });
        assert_eq!(ticked, [p1, p2]);
        assert_eq!(positions(&world), [p1, p2, p3]);
        assert_eq!(pass(&mut world, |_, _| {}), [p1, p2, p3]);

        // Rebinding keeps the place in the list.
        world.put(p1, state("minecraft:crafter"));
        world.context().tickers.add(p1, crafter);
        assert_eq!(pass(&mut world, |_, _| {}), [p1, p2, p3]);
        assert_eq!(
            world.context_ref().tickers.get(p1),
            Some(Ticker {
                pos: p1,
                kind: crafter
            })
        );

        // Removed during the pass, before the pass reaches it: not ticked, dropped.
        let ticked = pass(&mut world, |world, ticker| {
            if ticker.pos == p1 {
                world.context().tickers.remove(p2);
            }
        });
        assert_eq!(ticked, [p1, p3]);
        assert_eq!(positions(&world), [p1, p3]);

        // A block that is not valid for the type: skipped, kept.
        world.put(p3, state("minecraft:stone"));
        assert_eq!(pass(&mut world, |_, _| {}), [p1]);
        world.put(p3, moving);

        // A chunk that is not block ticking: skipped, kept.
        world.context().tickers.add(p4, piston);
        world.set_ticking(p4.chunk(), false);
        assert_eq!(pass(&mut world, |_, _| {}), [p1, p3]);
        world.set_ticking(p4.chunk(), true);
        assert_eq!(pass(&mut world, |_, _| {}), [p1, p3, p4]);

        // Removed and added again: a new wrapper at the end.
        world.context().tickers.remove(p1);
        world.context().tickers.add(p1, crafter);
        assert_eq!(pass(&mut world, |_, _| {}), [p3, p4, p1]);

        // Replaced by a block entity that does not tick; the chunk of p4 unloads.
        world
            .context()
            .tickers
            .update(p3, kind("minecraft:chest"), 0, &Environment::default());
        world.context().tickers.unload_chunk(p4.chunk());
        assert_eq!(positions(&world), [p1]);
        assert_eq!(world.context_ref().tickers.len(), 1);
    }

    #[test]
    fn block_entity_mutators_and_chunk_loads_keep_tickers() {
        let piston = kind("minecraft:piston");
        let mut world = MemoryWorld::new();
        let at = |x, y, z| BlockPos::new(x, y, z);
        // Put out of (y, z, x) order.
        let positions = [at(5, 65, 0), at(3, 64, 2), at(1, 64, 2)];
        for pos in positions {
            let entity = BlockEntity::new_at(piston, pos.x, pos.y, pos.z).unwrap();
            world.put_block_entity(pos, entity);
        }
        assert_eq!(world.context_ref().tickers.len(), 3);
        // A non-ticking block entity replaces one; another is taken.
        let chest = BlockEntity::new_at(kind("minecraft:chest"), 5, 65, 0).unwrap();
        world.put_block_entity(positions[0], chest);
        world.take_block_entity(positions[1]);
        let left: Vec<BlockPos> = world
            .context_ref()
            .tickers
            .tickers()
            .iter()
            .map(|t| t.pos)
            .collect();
        assert_eq!(left, [positions[2]]);

        // A chunk's block entities join in the order of vanilla's map (`load_order`); the
        // chest takes its place in the map but has no ticker.
        world.put_block_entity(positions[1], BlockEntity::new_at(piston, 3, 64, 2).unwrap());
        world.put_block_entity(at(0, 70, 0), BlockEntity::new_at(piston, 0, 70, 0).unwrap());
        let mut tickers = BlockEntityTickers::new();
        tickers.add_chunk(
            world.chunk(positions[0].chunk()).unwrap(),
            &Environment::default(),
        );
        let order: Vec<BlockPos> = tickers.tickers().iter().map(|t| t.pos).collect();
        let expected: Vec<BlockPos> =
            load_order(&[positions[0], at(1, 64, 2), at(3, 64, 2), at(0, 70, 0)])
                .into_iter()
                .filter(|&pos| pos != positions[0])
                .collect();
        assert_eq!(order, expected);
        assert_eq!(order.len(), 3);
    }

    /// M9b D24: the ticking kinds and their state rules.
    #[test]
    fn ticking_kinds_and_predicates() {
        let env = Environment::default();
        let nether = Environment {
            has_skylight: false,
            ..Environment::default()
        };
        let with = |name: &str, properties: &[(&str, &str)]| {
            plank_data::blocks::block(name)
                .unwrap()
                .state_with(properties)
                .unwrap()
        };
        for (entity, block) in [
            ("minecraft:piston", "minecraft:moving_piston"),
            ("minecraft:crafter", "minecraft:crafter"),
            ("minecraft:furnace", "minecraft:furnace"),
            ("minecraft:smoker", "minecraft:smoker"),
            ("minecraft:blast_furnace", "minecraft:blast_furnace"),
            ("minecraft:brewing_stand", "minecraft:brewing_stand"),
            ("minecraft:hopper", "minecraft:hopper"),
            ("minecraft:end_gateway", "minecraft:end_gateway"),
            ("minecraft:shulker_box", "minecraft:red_shulker_box"),
            ("minecraft:bell", "minecraft:bell"),
            ("minecraft:beacon", "minecraft:beacon"),
            ("minecraft:conduit", "minecraft:conduit"),
            ("minecraft:vault", "minecraft:vault"),
        ] {
            assert!(ticks(kind(entity), state(block), &env), "{entity}");
            assert!(ticks(kind(entity), state(block), &nether), "{entity}");
        }
        // Campfires tick lit or not (cooking, or cooling).
        for block in ["minecraft:campfire", "minecraft:soul_campfire"] {
            for lit in ["true", "false"] {
                let campfire = with(block, &[("lit", lit)]);
                assert!(ticks(kind("minecraft:campfire"), campfire, &env), "{block}");
            }
        }
        // Daylight detectors only with sky light; jukebox only with a record.
        let detector = state("minecraft:daylight_detector");
        assert!(ticks(kind("minecraft:daylight_detector"), detector, &env));
        assert!(!ticks(
            kind("minecraft:daylight_detector"),
            detector,
            &nether
        ));
        let jukebox = kind("minecraft:jukebox");
        assert!(ticks(
            jukebox,
            with("minecraft:jukebox", &[("has_record", "true")]),
            &env
        ));
        assert!(!ticks(
            jukebox,
            with("minecraft:jukebox", &[("has_record", "false")]),
            &env
        ));
        // 26.4: a playlist jukebox without a record ticks too; in 26.3 it does not.
        let playlist = with(
            "minecraft:jukebox",
            &[("has_record", "false"), ("playlist_mode", "true")],
        );
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            assert!(ticks(jukebox, playlist, &env), "26.4 playlist ticker");
        });
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            assert!(
                !ticks(jukebox, playlist, &env),
                "26.3 has no playlist ticker"
            );
        });
        // Types without a server ticker.
        for entity in [
            "minecraft:chest",
            "minecraft:barrel",
            "minecraft:sign",
            "minecraft:lectern",
        ] {
            assert_eq!(ticking_kind(kind(entity)), None, "{entity}");
            assert!(
                !ticks(kind(entity), state("minecraft:stone"), &env),
                "{entity}"
            );
        }
        assert_eq!(
            ticking_kind(kind("minecraft:smoker")),
            Some(TickingKind::Furnace)
        );
    }

    /// M9b D24: a state change that keeps the block entity asks the predicate again: a jukebox
    /// gains and loses its ticker with `has_record`; a campfire put out keeps its place.
    #[test]
    fn state_change_rebinds_ticker() {
        use crate::world::flags::UpdateFlags;

        let with = |name: &str, properties: &[(&str, &str)]| {
            plank_data::blocks::block(name)
                .unwrap()
                .state_with(properties)
                .unwrap()
        };
        let mut world = MemoryWorld::new();
        let campfire = BlockPos::new(0, 64, 0);
        let hopper = BlockPos::new(2, 64, 0);
        let jukebox = BlockPos::new(4, 64, 0);
        world.set_block_default(
            campfire,
            with("minecraft:campfire", &[("lit", "true")]),
            UpdateFlags::ALL,
        );
        world.set_block_default(hopper, state("minecraft:hopper"), UpdateFlags::ALL);
        world.set_block_default(
            jukebox,
            with("minecraft:jukebox", &[("has_record", "false")]),
            UpdateFlags::ALL,
        );
        assert_eq!(positions(&world), [campfire, hopper]);
        // The record goes in: the kept block entity gains its ticker, at the end.
        world.set_block_default(
            jukebox,
            with("minecraft:jukebox", &[("has_record", "true")]),
            UpdateFlags::ALL,
        );
        assert_eq!(positions(&world), [campfire, hopper, jukebox]);
        // The campfire goes out: the ticker is rebound in place.
        world.set_block_default(
            campfire,
            with("minecraft:campfire", &[("lit", "false")]),
            UpdateFlags::ALL,
        );
        assert_eq!(positions(&world), [campfire, hopper, jukebox]);
        // The record comes out: the ticker is dropped.
        world.set_block_default(
            jukebox,
            with("minecraft:jukebox", &[("has_record", "false")]),
            UpdateFlags::ALL,
        );
        assert_eq!(positions(&world), [campfire, hopper]);
        assert_eq!(pass(&mut world, |_, _| {}), [campfire, hopper]);
        // A daylight detector in a dimension without sky light gets none.
        let mut nether = MemoryWorld::new();
        nether.set_environment(Environment {
            has_skylight: false,
            ..Environment::default()
        });
        nether.set_block_default(
            campfire,
            state("minecraft:daylight_detector"),
            UpdateFlags::ALL,
        );
        assert!(positions(&nether).is_empty());
    }

    /// Spike S1b: twelve hoppers in chunk (1, 1), three groups of four around a chest
    /// position; Paper ticked them after a restart in fastutil map order.
    #[test]
    fn load_order_per_s1b() {
        let group = |cx: i32, cy: i32, cz: i32| {
            [
                ('T', BlockPos::new(cx, cy + 1, cz)),
                ('N', BlockPos::new(cx, cy, cz - 1)),
                ('S', BlockPos::new(cx, cy, cz + 1)),
                ('W', BlockPos::new(cx - 1, cy, cz)),
            ]
        };
        let mut named: Vec<(String, BlockPos)> = Vec::new();
        for (name, centre) in [
            ("G1", (20, -59, 20)),
            ("G2", (25, -59, 27)),
            ("G3", (29, -59, 18)),
        ] {
            for (side, pos) in group(centre.0, centre.1, centre.2) {
                named.push((format!("{name}{side}"), pos));
            }
        }
        let pos_of = |name: &str| named.iter().find(|(n, _)| n == name).unwrap().1;
        let name_of = |pos: BlockPos| named.iter().find(|(_, p)| *p == pos).unwrap().0.clone();
        let names = |order: &[BlockPos]| order.iter().map(|&p| name_of(p)).collect::<Vec<_>>();
        let list = |text: &str| text.split(' ').map(pos_of).collect::<Vec<_>>();

        // The map filled in the saved list's order iterates as observed.
        let saved = list("G2S G1W G1N G1T G1S G3W G3N G3T G3S G2T G2N G2W");
        let observed = "G1S G3S G2T G3W G1W G2N G3N G1N G2W G3T G1T G2S";
        assert_eq!(names(&fastutil_order(&saved)).join(" "), observed);
        // Per group (each group's chest received its hoppers' logs in this order).
        let order = names(&fastutil_order(&saved));
        for (group, expected) in [("G1", "SWNT"), ("G2", "TNWS"), ("G3", "SWNT")] {
            let sides: String = order
                .iter()
                .filter(|n| n.starts_with(group))
                .map(|n| n.chars().nth(2).unwrap())
                .collect();
            assert_eq!(sides, expected, "{group}");
        }
        // Filled in placement order instead, the probing differs: rejected by the run.
        let placed = list("G1W G1S G1N G1T G2T G2W G2N G2S G3S G3T G3W G3N");
        assert_ne!(names(&fastutil_order(&placed)).join(" "), observed);
        // The saved list is the `HashSet` of the keys taken in map order (placement order
        // filled the map when the hoppers were placed).
        assert_eq!(saved_list_order(&fastutil_order(&placed)), saved);
        // From the positions alone, the rebuilt list gives the observed order.
        assert_eq!(names(&load_order(&placed)).join(" "), observed);

        // End to end: a chunk holding the twelve hoppers (and a chest) registers them so.
        let mut world = MemoryWorld::new();
        let hopper = kind("minecraft:hopper");
        for &(_, pos) in &named {
            world.put(pos, state("minecraft:hopper"));
            world.put_block_entity(
                pos,
                BlockEntity::new_at(hopper, pos.x, pos.y, pos.z).unwrap(),
            );
        }
        let chest = BlockPos::new(20, -59, 20);
        world.put(chest, state("minecraft:chest"));
        world.put_block_entity(
            chest,
            BlockEntity::new_at(kind("minecraft:chest"), chest.x, chest.y, chest.z).unwrap(),
        );
        let mut tickers = BlockEntityTickers::new();
        tickers.add_chunk(
            world.chunk(ChunkPos::new(1, 1)).unwrap(),
            &Environment::default(),
        );
        let registered: Vec<BlockPos> = tickers.tickers().iter().map(|t| t.pos).collect();
        let without_chest: Vec<BlockPos> =
            load_order(&[named.iter().map(|n| n.1).collect::<Vec<_>>(), vec![chest]].concat())
                .into_iter()
                .filter(|&p| p != chest)
                .collect();
        assert_eq!(registered, without_chest);
    }

    /// The fastutil model past one doubling (25 keys and more): every key once, the table
    /// order pinned by an independent implementation of the same rules.
    #[test]
    fn fastutil_order_grows_past_24_keys() {
        let keys: Vec<BlockPos> = (0..30)
            .map(|i| BlockPos::new(i % 16, 64 + i / 16, i % 7))
            .collect();
        let order = fastutil_order(&keys);
        let pinned = [
            15, 5, 7, 10, 13, 2, 21, 24, 26, 0, 8, 18, 14, 20, 19, 6, 25, 17, 1, 28, 9, 29, 3, 11,
            22, 4, 23, 27, 12, 16,
        ];
        let expected: Vec<BlockPos> = pinned.iter().map(|&i| keys[i]).collect();
        assert_eq!(order, expected);
        // A repeated key keeps its first place.
        let mut repeated = keys.clone();
        repeated.push(keys[3]);
        assert_eq!(fastutil_order(&repeated), order);
        assert_eq!(fastutil_max_fill(32), 24);
        assert_eq!(fastutil_max_fill(64), 48);
    }

    #[test]
    fn a_geyser_ticks_unless_it_is_dry() {
        let sulfur = kind("minecraft:potent_sulfur");
        let environment = MemoryWorld::new().context().environment;
        let dry = state("minecraft:potent_sulfur");
        assert!(!ticks(sulfur, dry, &environment));
        for phase in ["wet", "dormant", "erupting", "continuous"] {
            let state = crate::blocks::families::state::with(dry, "potent_sulfur_state", phase);
            assert!(ticks(sulfur, state, &environment), "{phase}");
        }
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(1, 64, 0);
        let wet = crate::blocks::families::state::with(dry, "potent_sulfur_state", "wet");
        world.set_block_default(pos, wet, crate::world::flags::UpdateFlags::ALL);
        assert_eq!(positions(&world), [pos]);
        world.set_block_default(pos, dry, crate::world::flags::UpdateFlags::ALL);
        assert!(positions(&world).is_empty());
    }
}
