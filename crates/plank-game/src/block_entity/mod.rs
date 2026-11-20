//! The live block-entity store (M9 design D15): the decoded state of block entities, kept as
//! long as the level in [`WorldContext::block_entities`](crate::world::WorldContext).
//!
//! Package C implements it: entries are decoded lazily on first access ([`ensure`]) from the
//! block entity's NBT, every committed change is written through to the NBT at once (so saves,
//! drops, chunk packets and Paper always see current data), and a whole chunk's entries are
//! dropped at unload. Invalidation contract (the W0 seam): the raw
//! [`BlockWorld`](crate::world::BlockWorld) mutators `block_entity_mut`, `put_block_entity`
//! and `take_block_entity` drop the live entry at their position
//! ([`BlockEntityStore::invalidate`]) in both implementations.
//!
//! W0 stub: the store holds entries but nothing decodes them yet; [`ensure`] finds nothing.

use std::collections::HashMap;

use plank_types::{BlockPos, ChunkPos};
use plank_world::LocalPos;

use crate::container::block_entity::ContainerContents;
use crate::container::openers::{OpenersCounter, ShulkerLid};
use crate::piston::moving::MovingPiston;
use crate::redstone::crafter::CrafterLive;
use crate::world::BlockWorld;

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

/// The decoded state of a live block entity (the variant list is fixed by package C).
#[derive(Debug, Clone, PartialEq)]
pub enum LiveState {
    /// Chests of every kind, trapped chests, barrels, shulker boxes, dispensers, droppers and
    /// hoppers.
    Container(ContainerLive),
    /// An ender chest's opener counter (its items are the player's).
    EnderChest(OpenersCounter),
    /// A moving piston (package R6).
    MovingPiston(MovingPiston),
    /// A crafter (package R8).
    Crafter(CrafterLive),
}

/// A container's live state.
#[derive(Debug, Clone, PartialEq)]
pub struct ContainerLive {
    /// The slots.
    pub contents: ContainerContents,
    /// Chests, barrels: who has it open.
    pub openers: Option<OpenersCounter>,
    /// Shulker boxes: the lid.
    pub lid: Option<ShulkerLid>,
    /// `setChanged` calls since the last commit.
    pub changes: u32,
}

/// The level's live block entities; see the module documentation.
#[derive(Debug, Clone, Default)]
pub struct BlockEntityStore {
    entries: HashMap<ChunkPos, HashMap<LocalPos, Live>>,
    next_generation: u64,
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

    /// The live entry at `pos`, mutable, if decoded (no write-through: for lending).
    pub fn get_mut(&mut self, pos: BlockPos) -> Option<&mut Live> {
        self.entries.get_mut(&pos.chunk())?.get_mut(&local(pos))
    }

    /// The generation of the live entry at `pos`.
    pub fn generation(&self, pos: BlockPos) -> Option<u64> {
        self.get(pos).map(|live| live.generation)
    }

    /// Drops the live entry at `pos` (the raw block-entity mutators call it).
    pub fn invalidate(&mut self, pos: BlockPos) {
        if let Some(chunk) = self.entries.get_mut(&pos.chunk()) {
            chunk.remove(&local(pos));
            if chunk.is_empty() {
                self.entries.remove(&pos.chunk());
            }
        }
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
}

/// Decodes the block entity at `pos` into the store unless it is live already, when its type
/// is the one the block expects. Returns the entry's generation. W0 stub: `None`.
pub fn ensure(world: &mut dyn BlockWorld, pos: BlockPos) -> Option<u64> {
    let _ = world;
    let _ = pos;
    None
}

/// [`ensure`], then `f` on the entry taken out of the store, then [`commit`] and the entry
/// put back. `None` when nothing is live at `pos`.
pub fn with_live<R>(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    f: impl FnOnce(&mut dyn BlockWorld, &mut Live) -> R,
) -> Option<R> {
    ensure(world, pos)?;
    let mut live = take(world, pos)?;
    let result = f(world, &mut live);
    put(world, pos, live);
    commit(world, pos);
    Some(result)
}

fn take(world: &mut dyn BlockWorld, pos: BlockPos) -> Option<Live> {
    world
        .context()
        .block_entities
        .entries
        .get_mut(&pos.chunk())?
        .remove(&local(pos))
}

fn put(world: &mut dyn BlockWorld, pos: BlockPos, live: Live) {
    world
        .context()
        .block_entities
        .entries
        .entry(pos.chunk())
        .or_default()
        .insert(local(pos), live);
}

/// Commits the entry at `pos`: when it changed, writes it through to the block entity's NBT,
/// then replays one `updateNeighbourForOutputSignal` per `setChanged` (unless the block is
/// air) and resets the count. W0 stub: nothing.
pub fn commit(world: &mut dyn BlockWorld, pos: BlockPos) {
    let _ = (world, pos);
}

/// The comparator value of the container at `pos` (a chest combined with its other half).
/// W0 stub: 0.
pub fn container_fill(world: &mut dyn BlockWorld, pos: BlockPos) -> i32 {
    let _ = (world, pos);
    0
}
