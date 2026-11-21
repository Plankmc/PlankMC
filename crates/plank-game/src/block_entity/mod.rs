//! The live block-entity store (M9 design D15): the decoded state of block entities, kept as
//! long as the level in [`WorldContext::block_entities`](crate::world::WorldContext).
//!
//! # Life cycle
//!
//! An entry is decoded lazily on first access ([`ensure`]) from the block entity's NBT, when
//! the block entity's type is the one the block at its position expects; nothing is decoded at
//! load. A whole chunk's entries are dropped when it unloads ([`BlockEntityStore::unload_chunk`],
//! phase 5b). Each decode gets a new generation: menus remember the generations they opened
//! (D16), so a menu whose block entity was decoded again is no longer valid.
//!
//! # Invalidation contract
//!
//! The raw [`BlockWorld`] mutators `block_entity_mut`, `put_block_entity` and
//! `take_block_entity` drop the live entry at their position
//! ([`BlockEntityStore::invalidate`]) in both implementations, so `set_block`'s block-entity
//! removal and creation, `/setblock` NBT merges and placement components invalidate it. The
//! store writes the NBT itself with the entry taken out of the map ([`write_through`]).
//!
//! An invalidated entry is not lost at once: like vanilla's removed block-entity object, which
//! an open menu keeps showing until `stillValid` closes it, it stays *detached*, reachable by
//! its generation ([`BlockEntityStore::take_detached`]), until the application releases the
//! detached entries after its menu validity pass ([`BlockEntityStore::clear_detached`]).
//! Nothing is written through from a detached entry.
//!
//! # Write-through
//!
//! Every committed change re-encodes the keys the kind owns into the NBT at once ([`commit`]):
//! `Items` for containers (with `items_tag`'s rules, locked slots included), the moving
//! piston's and the crafter's keys through their own encoders. Saves, autosaves, drops, chunk
//! packets and Paper therefore always read current data, and saving needs no flush. Opener
//! counters and shulker lids are transient, as in vanilla.
//!
//! A commit then replays `updateNeighbourForOutputSignal` once per `setChanged` the change
//! counted ([`ContainerContents::changes`]), unless the block is air: comparators hear a menu
//! click inside the click handler (spike S9).
//!
//! # Ticking block entities (M9b)
//!
//! The M9b kinds' live structs, codecs and tickers live in their modules: [`furnace`],
//! [`brewing`], [`campfire`], [`hopper`] (design D23), [`jukebox`], [`lectern`], [`gateway`]
//! and [`shulker`] (D35); [`crate::world::be_tickers::dispatch`] runs their tickers.

pub mod brewing;
pub mod campfire;
pub mod furnace;
pub mod gateway;
pub mod hopper;
pub mod jukebox;
pub mod lectern;
pub mod shulker;

use std::collections::HashMap;

use plank_nbt::Compound;
use plank_types::{BlockPos, ChunkPos};
use plank_world::LocalPos;

use crate::container::block_entity::{ContainerContents, write_items};
use crate::container::openers::{OpenersCounter, ShulkerLid};
use crate::container::{ChestCombine, ContainerKind, resolve_chest};
use crate::piston::moving::MovingPiston;
use crate::redstone::analog::fill_signal;
use crate::redstone::crafter::CrafterLive;
use crate::world::{BlockWorld, block_id};

/// One live block entity.
#[derive(Debug, Clone, PartialEq)]
pub struct Live {
    /// Its `minecraft:block_entity_type` registry id.
    pub kind: u32,
    /// Changes whenever the entry is decoded again (menus compare it, D16).
    pub generation: u64,
    /// The decoded state.
    pub state: LiveState,
}

/// The decoded state of a live block entity.
#[derive(Debug, Clone, PartialEq)]
pub enum LiveState {
    /// Chests of every kind, trapped chests, barrels, shulker boxes, dispensers, droppers and
    /// hoppers.
    Container(ContainerLive),
    /// An ender chest's opener counter (its items are the player's).
    EnderChest(OpenersCounter),
    /// A moving piston (package R6).
    MovingPiston(MovingPiston),
    /// A crafter: its nine slots (`Items`) and its own keys (package R8).
    Crafter(ContainerLive, CrafterLive),
}

/// A container's live state.
#[derive(Debug, Clone, PartialEq)]
pub struct ContainerLive {
    /// The slots, with the `setChanged` count since the last commit
    /// ([`ContainerContents::changes`]).
    pub contents: ContainerContents,
    /// Chests, barrels: who has it open.
    pub openers: Option<OpenersCounter>,
    /// Shulker boxes: the lid.
    pub lid: Option<ShulkerLid>,
}

impl Live {
    /// The container slots, for containers and crafters.
    pub fn contents(&self) -> Option<&ContainerContents> {
        match &self.state {
            LiveState::Container(container) | LiveState::Crafter(container, _) => {
                Some(&container.contents)
            }
            _ => None,
        }
    }

    /// The container slots, mutable, for containers and crafters (no write-through: the caller
    /// commits).
    pub fn contents_mut(&mut self) -> Option<&mut ContainerContents> {
        match &mut self.state {
            LiveState::Container(container) | LiveState::Crafter(container, _) => {
                Some(&mut container.contents)
            }
            _ => None,
        }
    }

    /// The opener counter of chests, barrels and ender chests.
    pub fn openers(&self) -> Option<&OpenersCounter> {
        match &self.state {
            LiveState::Container(container) => container.openers.as_ref(),
            LiveState::EnderChest(counter) => Some(counter),
            _ => None,
        }
    }

    /// The opener counter, mutable.
    pub fn openers_mut(&mut self) -> Option<&mut OpenersCounter> {
        match &mut self.state {
            LiveState::Container(container) => container.openers.as_mut(),
            LiveState::EnderChest(counter) => Some(counter),
            _ => None,
        }
    }

    /// A shulker box's lid.
    pub fn lid(&self) -> Option<&ShulkerLid> {
        match &self.state {
            LiveState::Container(container) => container.lid.as_ref(),
            _ => None,
        }
    }

    /// A shulker box's lid, mutable.
    pub fn lid_mut(&mut self) -> Option<&mut ShulkerLid> {
        match &mut self.state {
            LiveState::Container(container) => container.lid.as_mut(),
            _ => None,
        }
    }

    /// Clears and returns the `setChanged` count since the last commit.
    fn take_changes(&mut self) -> u32 {
        self.contents_mut()
            .map_or(0, ContainerContents::take_changes)
    }

    /// Writes the keys this kind owns into `nbt`.
    fn encode(&self, nbt: &mut Compound) -> Result<(), String> {
        let omit_empty = layout(self.kind).is_some_and(|layout| layout.omit_empty);
        match &self.state {
            LiveState::Container(container) => {
                write_items(nbt, &container.contents, omit_empty).map_err(|e| e.to_string())
            }
            LiveState::Crafter(container, crafter) => {
                write_items(nbt, &container.contents, omit_empty).map_err(|e| e.to_string())?;
                crafter.encode(nbt);
                Ok(())
            }
            LiveState::MovingPiston(piston) => {
                piston.encode(nbt);
                Ok(())
            }
            LiveState::EnderChest(_) => Ok(()),
        }
    }
}

/// Something the store could not do quietly; the application logs these
/// ([`BlockEntityStore::take_warnings`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreWarning {
    /// Entries of a container's `Items` could not be decoded: they stay locked in their slots.
    LockedStacks {
        /// The container.
        pos: BlockPos,
        /// How many entries.
        count: usize,
    },
    /// A write-through failed to encode: the NBT keeps its previous value.
    EncodeFailed {
        /// The block entity.
        pos: BlockPos,
        /// What failed.
        error: String,
    },
}

/// The level's live block entities; see the module documentation.
#[derive(Debug, Clone, Default)]
pub struct BlockEntityStore {
    entries: HashMap<ChunkPos, HashMap<LocalPos, Live>>,
    next_generation: u64,
    warnings: Vec<StoreWarning>,
    /// Invalidated entries by generation, with their position, until released.
    detached: HashMap<u64, (BlockPos, Live)>,
}

fn local(pos: BlockPos) -> LocalPos {
    LocalPos::from_block(pos.x, pos.y, pos.z)
}

impl BlockEntityStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// The live entry at `pos`, if decoded (no write-through: for lending).
    pub fn get(&self, pos: BlockPos) -> Option<&Live> {
        self.entries.get(&pos.chunk())?.get(&local(pos))
    }

    /// The live entry at `pos`, mutable, if decoded (no write-through: for lending; the
    /// caller [`commit`]s).
    pub fn get_mut(&mut self, pos: BlockPos) -> Option<&mut Live> {
        self.entries.get_mut(&pos.chunk())?.get_mut(&local(pos))
    }

    /// The generation of the live entry at `pos`.
    pub fn generation(&self, pos: BlockPos) -> Option<u64> {
        self.get(pos).map(|live| live.generation)
    }

    /// The opener count of the chest, barrel or ender chest at `pos` (0 when it is not live:
    /// counts are transient). The trapped chest's signal reads it.
    pub fn opener_count(&self, pos: BlockPos) -> i32 {
        self.get(pos)
            .and_then(Live::openers)
            .map_or(0, OpenersCounter::count)
    }

    /// The lid of the shulker box at `pos`, when it is live.
    pub fn shulker_lid(&self, pos: BlockPos) -> Option<&ShulkerLid> {
        self.get(pos).and_then(Live::lid)
    }

    /// Takes the live entry at `pos` out of the store (to lend it while the world is used
    /// elsewhere); [`BlockEntityStore::put`] returns it.
    pub fn take(&mut self, pos: BlockPos) -> Option<Live> {
        let chunk = self.entries.get_mut(&pos.chunk())?;
        let live = chunk.remove(&local(pos));
        if chunk.is_empty() {
            self.entries.remove(&pos.chunk());
        }
        live
    }

    /// Puts a live entry (back) at `pos`.
    pub fn put(&mut self, pos: BlockPos, live: Live) {
        self.entries
            .entry(pos.chunk())
            .or_default()
            .insert(local(pos), live);
    }

    /// Drops the live entry at `pos` (the raw block-entity mutators call it); it stays
    /// detached until [`BlockEntityStore::clear_detached`].
    pub fn invalidate(&mut self, pos: BlockPos) {
        if let Some(live) = self.take(pos) {
            self.detached.insert(live.generation, (pos, live));
        }
    }

    /// Takes the detached entry of `generation` (an invalidated entry an open menu may still
    /// show) with its position; [`BlockEntityStore::put_detached`] returns it.
    pub fn take_detached(&mut self, generation: u64) -> Option<(BlockPos, Live)> {
        self.detached.remove(&generation)
    }

    /// Puts a detached entry back.
    pub fn put_detached(&mut self, pos: BlockPos, live: Live) {
        self.detached.insert(live.generation, (pos, live));
    }

    /// Forgets the detached entries (the application calls it once the menus that showed them
    /// were closed).
    pub fn clear_detached(&mut self) {
        self.detached.clear();
    }

    /// Drops every live entry of `chunk` (it unloads).
    pub fn unload_chunk(&mut self, chunk: ChunkPos) {
        self.entries.remove(&chunk);
    }

    /// The next generation number.
    pub fn next_generation(&mut self) -> u64 {
        self.next_generation += 1;
        self.next_generation
    }

    /// Number of live entries.
    pub fn len(&self) -> usize {
        self.entries.values().map(HashMap::len).sum()
    }

    /// Whether no entry is live.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Takes what the store could not do quietly since the last call.
    pub fn take_warnings(&mut self) -> Vec<StoreWarning> {
        std::mem::take(&mut self.warnings)
    }
}

/// How a container block entity type is decoded and encoded.
#[derive(Debug, Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent per-type traits of vanilla's container classes"
)]
struct ContainerLayout {
    size: usize,
    openers: bool,
    lid: bool,
    /// An empty `Items` list is left out (shulker boxes).
    omit_empty: bool,
    /// `setItem` counts as a `setChanged` (all but hoppers).
    set_counts: bool,
}

/// The container layout of block entity type `kind`, `None` for the other types.
fn layout(kind: u32) -> Option<ContainerLayout> {
    let name = plank_items::registry::entry_of("minecraft:block_entity_type", kind)?;
    let plain = |size| ContainerLayout {
        size,
        openers: false,
        lid: false,
        omit_empty: false,
        set_counts: true,
    };
    Some(match name {
        "minecraft:chest" | "minecraft:trapped_chest" | "minecraft:barrel" => ContainerLayout {
            openers: true,
            ..plain(27)
        },
        "minecraft:shulker_box" => ContainerLayout {
            lid: true,
            omit_empty: true,
            ..plain(27)
        },
        "minecraft:dispenser" | "minecraft:dropper" | "minecraft:crafter" => plain(9),
        "minecraft:hopper" => ContainerLayout {
            set_counts: false,
            ..plain(5)
        },
        _ => return None,
    })
}

/// Decodes a block entity of type `kind`: its live state and the number of locked stacks.
fn decode(kind: u32, nbt: &Compound) -> Option<(LiveState, usize)> {
    let name = plank_items::registry::entry_of("minecraft:block_entity_type", kind)?;
    match name {
        "minecraft:ender_chest" => {
            return Some((LiveState::EnderChest(OpenersCounter::default()), 0));
        }
        "minecraft:piston" => {
            return MovingPiston::decode(nbt).map(|piston| (LiveState::MovingPiston(piston), 0));
        }
        _ => {}
    }
    let layout = layout(kind)?;
    let (mut contents, locked) = ContainerContents::decode(nbt, layout.size);
    if !layout.set_counts {
        contents = contents.without_set_counts();
    }
    let container = ContainerLive {
        contents,
        openers: layout.openers.then(OpenersCounter::default),
        lid: layout.lid.then(ShulkerLid::default),
    };
    let state = if name == "minecraft:crafter" {
        LiveState::Crafter(container, CrafterLive::decode(nbt))
    } else {
        LiveState::Container(container)
    };
    Some((state, locked))
}

/// Decodes the block entity at `pos` into the store unless it is live already, when its type
/// is the one the block expects. Returns the entry's generation; `None` when nothing at `pos`
/// has a live form (no block entity, a mismatched one, or a type the store does not keep).
pub fn ensure(world: &mut dyn BlockWorld, pos: BlockPos) -> Option<u64> {
    let expected = plank_world::expected_block_entity(world.state(pos));
    if let Some(live) = world.context_ref().block_entities.get(pos) {
        if Some(live.kind) == expected {
            return Some(live.generation);
        }
        // The block no longer expects this block entity (a raw state write): stale.
        world.context().block_entities.invalidate(pos);
    }
    let expected = expected?;
    let entity = world.block_entity(pos).filter(|e| e.kind == expected)?;
    let (state, locked) = decode(expected, &entity.nbt)?;
    let store = &mut world.context().block_entities;
    if locked > 0 {
        store
            .warnings
            .push(StoreWarning::LockedStacks { pos, count: locked });
    }
    let generation = store.next_generation();
    store.put(
        pos,
        Live {
            kind: expected,
            generation,
            state,
        },
    );
    Some(generation)
}

/// [`ensure`], then `f` on the entry taken out of the store, then the entry put back and
/// [`commit`]ted. `None` when nothing is live at `pos`. While `f` runs the entry is out of the
/// store: `f` must not reach it through the world.
pub fn with_live<R>(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    f: impl FnOnce(&mut dyn BlockWorld, &mut Live) -> R,
) -> Option<R> {
    ensure(world, pos)?;
    let mut live = world.context().block_entities.take(pos)?;
    let result = f(world, &mut live);
    world.context().block_entities.put(pos, live);
    commit(world, pos);
    Some(result)
}

/// Commits the entry at `pos`: when its contents counted `setChanged` calls, writes it through
/// to the block entity's NBT, then replays one `updateNeighbourForOutputSignal` per call
/// (unless the block is air) and resets the count.
pub fn commit(world: &mut dyn BlockWorld, pos: BlockPos) {
    let Some(live) = world.context().block_entities.get_mut(pos) else {
        return;
    };
    let changes = live.take_changes();
    if changes == 0 {
        return;
    }
    write_through(world, pos);
    let state = world.state(pos);
    if plank_data::blocks::is_air(state) {
        return;
    }
    let block = block_id(state);
    for _ in 0..changes {
        crate::redstone::signal::update_neighbour_for_output_signal(world, pos, block);
    }
}

/// Re-encodes the keys the live entry at `pos` owns into its block entity's NBT (the chunk
/// becomes unsaved), whatever its change count. Moving pistons call it after their ticker.
pub fn write_through(world: &mut dyn BlockWorld, pos: BlockPos) {
    let Some(live) = world.context().block_entities.take(pos) else {
        return;
    };
    // The entry is out of the store: the raw mutator's invalidation finds nothing to drop.
    let result = world
        .block_entity_mut(pos)
        .map_or(Ok(()), |entity| live.encode(&mut entity.nbt));
    let store = &mut world.context().block_entities;
    if let Err(error) = result {
        store
            .warnings
            .push(StoreWarning::EncodeFailed { pos, error });
    }
    store.put(pos, live);
}

/// The comparator value of the container at `pos` (`getAnalogOutputSignal`): a chest is
/// combined with its other half the way a menu would open it (`ChestBlock.getContainer` with
/// the blocked test: a blocked chest reads 0) and reads the first half's slots, then the
/// second's; a crafter counts its filled or disabled slots; every other container reads its
/// fill ([`fill_signal`]); 0 for anything else.
///
/// A container whose `LootTable` is still pending reads the `Items` it holds: vanilla rolls
/// the loot when a comparator reads it, Plank does not roll container loot (M7 D23's known
/// difference) and leaves the key in place.
pub fn container_fill(world: &mut dyn BlockWorld, pos: BlockPos) -> i32 {
    let state = world.state(pos);
    if ContainerKind::of_state(state).is_some_and(ContainerKind::is_chest) {
        return match resolve_chest(world.as_dyn(), pos, state, false) {
            ChestCombine::None => 0,
            ChestCombine::Single(single) => fill_of(world, &[single]),
            ChestCombine::Double { first, second } => fill_of(world, &[first, second]),
        };
    }
    if ensure(world, pos).is_none() {
        return 0;
    }
    match world
        .context_ref()
        .block_entities
        .get(pos)
        .map(|l| &l.state)
    {
        Some(LiveState::Container(container)) => fill_signal(container.contents.slots()),
        Some(LiveState::Crafter(container, crafter)) => {
            let slots = container.contents.slots();
            let filled = (0..slots.len())
                .filter(|&i| {
                    !slots[i].is_empty()
                        || i32::try_from(i).is_ok_and(|i| crafter.disabled_slots.contains(&i))
                })
                .count();
            i32::try_from(filled).unwrap_or(i32::MAX)
        }
        _ => 0,
    }
}

/// The fill of the containers at `positions` taken as one (`CompoundContainer`).
fn fill_of(world: &mut dyn BlockWorld, positions: &[BlockPos]) -> i32 {
    for &pos in positions {
        if ensure(world, pos).is_none() {
            return 0;
        }
    }
    let store = &world.context_ref().block_entities;
    let halves: Vec<&ContainerContents> = positions
        .iter()
        .filter_map(|&pos| store.get(pos)?.contents())
        .collect();
    fill_signal(halves.iter().flat_map(|contents| contents.slots()))
}

#[cfg(test)]
mod tests;
