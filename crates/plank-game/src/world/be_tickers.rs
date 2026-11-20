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
//! present when a chunk loads join at 5b through [`BlockEntityTickers::add_chunk`], in Plank's
//! (y, z, x) order (vanilla walks a hash map there: a known difference).
//!
//! Ticking kinds in M9: `minecraft:piston` (moving pistons, R6) and `minecraft:crafter` (R8).

use std::collections::HashMap;
use std::sync::OnceLock;

use plank_types::{BlockPos, ChunkPos};
use plank_world::Chunk;

use super::BlockWorld;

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

/// The `minecraft:block_entity_type` ids of the kinds that tick in M9: piston, crafter.
fn ticking_kinds() -> [Option<u32>; 2] {
    static KINDS: OnceLock<[Option<u32>; 2]> = OnceLock::new();
    *KINDS.get_or_init(|| {
        let registry = plank_data::registry::static_registry("minecraft:block_entity_type");
        let id = |name| registry.and_then(|r| r.id_of(name));
        [id("minecraft:piston"), id("minecraft:crafter")]
    })
}

/// Whether block entities of type `kind` have a server ticker in M9 (`getTicker` is not null).
pub fn is_ticking_kind(kind: u32) -> bool {
    ticking_kinds().contains(&Some(kind))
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

    /// `updateBlockEntityTicker`: the block entity at `pos` is now of type `kind`; a ticking
    /// kind adds or rebinds its ticker, any other removes it.
    pub fn update(&mut self, pos: BlockPos, kind: u32) {
        if is_ticking_kind(kind) {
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

    /// Adds the tickers of the block entities `chunk` holds, in (y, z, x) order (5b, when the
    /// chunk's block entities join the level).
    pub fn add_chunk(&mut self, chunk: &Chunk) {
        let pos = chunk.pos();
        for (local, entity) in chunk.block_entities().live() {
            if is_ticking_kind(entity.kind) {
                let block = BlockPos::new(
                    pos.min_block_x() + i32::from(local.x),
                    local.y,
                    pos.min_block_z() + i32::from(local.z),
                );
                self.add(block, entity.kind);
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
    for index in 0..count {
        let Some(ticker) = world.context_ref().tickers.at(index) else {
            continue;
        };
        if !world.is_block_ticking(ticker.pos.chunk()) {
            continue;
        }
        if !plank_world::is_valid_for(ticker.kind, world.state(ticker.pos)) {
            continue;
        }
        tick(world, ticker);
    }
    world.context().tickers.end_pass();
}

/// Runs one ticker: the moving piston's (R6) or the crafter's (R8).
pub fn dispatch(world: &mut dyn BlockWorld, ticker: Ticker) {
    let [piston, crafter] = ticking_kinds();
    if Some(ticker.kind) == piston {
        crate::piston::moving::ticker(world, ticker.pos);
    } else if Some(ticker.kind) == crafter {
        crate::redstone::crafter::ticker(world, ticker.pos);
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
        world.context().tickers.update(p3, kind("minecraft:chest"));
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

        // A chunk's block entities join in (y, z, x) order.
        world.put_block_entity(positions[1], BlockEntity::new_at(piston, 3, 64, 2).unwrap());
        world.put_block_entity(at(0, 70, 0), BlockEntity::new_at(piston, 0, 70, 0).unwrap());
        let mut tickers = BlockEntityTickers::new();
        tickers.add_chunk(world.chunk(positions[0].chunk()).unwrap());
        let order: Vec<BlockPos> = tickers.tickers().iter().map(|t| t.pos).collect();
        assert_eq!(order, [at(1, 64, 2), at(3, 64, 2), at(0, 70, 0)]);
    }
}
