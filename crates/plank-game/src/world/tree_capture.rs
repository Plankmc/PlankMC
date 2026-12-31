//! Paper's tree capture (`captureTreeGeneration`; M9b design D34, M12).
//!
//! Paper turns it on around bone meal (the item and the dispenser) and around a sapling's
//! tree attempt (`SaplingBlock.advanceTree` at stage 1, unless it is already on). While it is
//! on, block writes do not reach the world: each is recorded (a position keeps the place of
//! its first write and takes the state and flags of its last one) and reads see the recorded
//! states. A write onto a block that cannot be destroyed (bedrock, end portal frames, ...) is
//! refused. Then, in that order, each recorded state is set with its flags (`setBlock` with
//! every side effect), and:
//!
//! * a recorded bee nest gets two or three bees (`CapturedBlockState.addBees`: the tree's own
//!   beehive decorator found no block entity while capturing, so Paper adds them afterwards
//!   with the level random: `2 + nextInt(2)` bees, each `nextInt(599)` ticks in the hive);
//! * a recorded position at the height of the origin (the used-on block or the sapling) that
//!   holds its recorded state notifies its neighbours once more with the same flags (Paper's
//!   "notify observers even if grow failed"): a sapling whose tree failed is recorded as
//!   itself, so setting it changes nothing, but its neighbours' shapes still update.

use plank_data::shapes::Aabb;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, ChunkPos};
use plank_world::{BlockEntity, BlockWrite, Chunk, ScheduledTicks};

use super::flags::{UPDATE_LIMIT, UpdateFlags};
use super::{BlockWorld, ContainerViewer, PlayerFacts, WorldContext};
use crate::blocks::BlockBehaviour;
use crate::blocks::families::state::name;
use crate::interaction::place::notify_and_update_physics;
use crate::loot::random::RandomSource;

/// A recorded write: position, state and flags (of the last write there).
pub type Entry = (BlockPos, u16, UpdateFlags);

/// A bee nest's bees added after the capture: at least this many.
const MIN_BEES: i32 = 2;
/// The random part of the bee count (`nextInt(2)`).
const EXTRA_BEES: i32 = 2;
/// `nextInt(599)`: a captured bee's ticks in the hive.
const BEE_TICKS: i32 = 599;
/// `BeehiveBlockEntity.MIN_OCCUPATION_TICKS_NECTARLESS`.
const MIN_TICKS_IN_HIVE: i32 = 600;

/// Paper's `captureTreeGeneration` over a world (see the module documentation): writes are
/// recorded, reads see them, everything else goes to the world.
pub struct Captured<'w> {
    /// The world under the capture.
    pub world: &'w mut dyn BlockWorld,
    /// The recorded writes in first-write order.
    entries: Vec<Entry>,
}

impl std::fmt::Debug for Captured<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Captured")
            .field("entries", &self.entries)
            .finish_non_exhaustive()
    }
}

impl<'w> Captured<'w> {
    /// Starts capturing the writes made to `world`.
    pub fn new(world: &'w mut dyn BlockWorld) -> Self {
        Self {
            world,
            entries: Vec::new(),
        }
    }

    /// A captured `setBlock`: refused onto an indestructible block, otherwise recorded.
    fn record(&mut self, pos: BlockPos, state: u16, flags: UpdateFlags) -> bool {
        let unsupported = self.world.context_ref().environment.unsupported;
        if !unsupported.allow_permanent_block_break_exploits && !is_destroyable(self.state(pos)) {
            return false;
        }
        match self.entries.iter_mut().find(|(at, _, _)| *at == pos) {
            Some(entry) => {
                entry.1 = state;
                entry.2 = flags;
            }
            None => self.entries.push((pos, state, flags)),
        }
        true
    }

    /// The recorded writes, releasing the world.
    pub fn finish(self) -> Vec<Entry> {
        self.entries
    }
}

/// `BlockState.isDestroyable` (Paper): every block but those with a destroy time of −1.
fn is_destroyable(state: u16) -> bool {
    plank_data::physics::block_of_state(state).is_none_or(|block| block.destroy_time >= 0.0)
}

/// The replay after the capture (see the module documentation): each recorded state set with
/// its flags, a bee nest given its bees, and, at the height of `origin`, Paper's second
/// notification where the state stayed.
pub fn replay(world: &mut dyn BlockWorld, entries: Vec<Entry>, origin: BlockPos) {
    for (pos, state, flags) in entries {
        world.set_block(pos, state, flags, UPDATE_LIMIT);
        if name(state) == "minecraft:bee_nest" {
            add_bees(world, pos);
        }
        if pos.y == origin.y && world.state(pos) == state {
            notify_and_update_physics(world, pos, state, flags, UPDATE_LIMIT);
        }
    }
}

/// Runs `grow` under the capture and replays it at `origin`, unless the world already
/// captures (Paper's `advanceTree`: the enclosing capture, bone meal's, replays instead).
/// Returns `grow`'s result.
pub fn with_capture(
    world: &mut dyn BlockWorld,
    origin: BlockPos,
    grow: impl FnOnce(&mut dyn BlockWorld) -> bool,
) -> bool {
    if world.captures_trees() {
        return grow(world);
    }
    let mut capture = Captured::new(world);
    let grown = grow(&mut capture);
    let entries = capture.finish();
    replay(world, entries, origin);
    grown
}

/// `CapturedBlockState.addBees`: when the bee nest at `pos` has its block entity, two or three
/// bees with random ticks in the hive, drawn from the level random.
fn add_bees(world: &mut dyn BlockWorld, pos: BlockPos) {
    if world.block_entity(pos).is_none() {
        return;
    }
    let random = &mut world.context().random;
    let count = MIN_BEES + random.next_int_bounded(EXTRA_BEES);
    let ticks: Vec<i32> = (0..count)
        .map(|_| random.next_int_bounded(BEE_TICKS))
        .collect();
    let Some(entity) = world.block_entity_mut(pos) else {
        return;
    };
    let mut bees = match entity.nbt.get("bees") {
        Some(Tag::List(list)) => list.clone(),
        _ => Vec::new(),
    };
    for ticks in ticks {
        // `storeBee` keeps at most three.
        if bees.len() >= 3 {
            break;
        }
        let mut data = Compound::new();
        data.insert("id", Tag::String("minecraft:bee".to_owned()));
        let mut bee = Compound::new();
        bee.insert("entity_data", Tag::Compound(data));
        bee.insert("min_ticks_in_hive", Tag::Int(MIN_TICKS_IN_HIVE));
        bee.insert("ticks_in_hive", Tag::Int(ticks));
        bees.push(Tag::Compound(bee));
    }
    entity.nbt.insert("bees", Tag::List(bees));
}

impl BlockWorld for Captured<'_> {
    fn as_dyn(&self) -> &dyn BlockWorld {
        self
    }

    fn as_dyn_mut(&mut self) -> &mut dyn BlockWorld {
        self
    }

    fn min_y(&self) -> i32 {
        self.world.min_y()
    }

    fn height(&self) -> i32 {
        self.world.height()
    }

    fn is_loaded(&self, pos: BlockPos) -> bool {
        self.world.is_loaded(pos)
    }

    fn state(&self, pos: BlockPos) -> u16 {
        self.entries
            .iter()
            .find(|(at, _, _)| *at == pos)
            .map_or_else(|| self.world.state(pos), |(_, state, _)| *state)
    }

    /// A write that bypassed `set_block` is recorded with `UPDATE_ALL` and reported as not
    /// written, so no side effect runs.
    fn write_state(&mut self, pos: BlockPos, state: u16) -> Option<BlockWrite> {
        self.record(pos, state, UpdateFlags::ALL);
        None
    }

    fn block_entity(&self, pos: BlockPos) -> Option<&BlockEntity> {
        self.world.block_entity(pos)
    }

    fn block_entity_mut(&mut self, pos: BlockPos) -> Option<&mut BlockEntity> {
        self.world.block_entity_mut(pos)
    }

    fn block_entity_quiet_mut(&mut self, pos: BlockPos) -> Option<&mut BlockEntity> {
        self.world.block_entity_quiet_mut(pos)
    }

    fn put_block_entity(&mut self, pos: BlockPos, entity: BlockEntity) -> Option<BlockEntity> {
        self.world.put_block_entity(pos, entity)
    }

    fn take_block_entity(&mut self, pos: BlockPos) -> Option<BlockEntity> {
        self.world.take_block_entity(pos)
    }

    fn block_changed(&mut self, pos: BlockPos) {
        self.world.block_changed(pos);
    }

    fn obstructing(&self, aabb: &Aabb) -> bool {
        self.world.obstructing(aabb)
    }

    fn ticks(&self, pos: BlockPos) -> Option<&ScheduledTicks> {
        self.world.ticks(pos)
    }

    fn ticks_mut(&mut self, pos: BlockPos) -> Option<&mut ScheduledTicks> {
        self.world.ticks_mut(pos)
    }

    fn game_time(&self) -> i64 {
        self.world.game_time()
    }

    fn context(&mut self) -> &mut WorldContext {
        self.world.context()
    }

    fn context_ref(&self) -> &WorldContext {
        self.world.context_ref()
    }

    fn behaviour(&self) -> &'static dyn BlockBehaviour {
        self.world.behaviour()
    }

    fn chunk_at(&self, pos: ChunkPos) -> Option<&Chunk> {
        self.world.chunk_at(pos)
    }

    fn is_block_ticking(&self, pos: ChunkPos) -> bool {
        self.world.is_block_ticking(pos)
    }

    fn container_viewers(&self) -> &[ContainerViewer] {
        self.world.container_viewers()
    }

    fn players(&self) -> &[PlayerFacts] {
        self.world.players()
    }

    fn meeting_point_near(&self, center: BlockPos, radius: i32) -> Option<BlockPos> {
        self.world.meeting_point_near(center, radius)
    }

    /// Paper's captured `setBlock`: recorded, not applied.
    fn set_block(&mut self, pos: BlockPos, state: u16, flags: UpdateFlags, limit: i32) -> bool {
        let _ = limit;
        self.record(pos, state, flags)
    }

    /// Paper's captured `setBlock` with the default limit.
    fn set_block_default(&mut self, pos: BlockPos, state: u16, flags: UpdateFlags) -> bool {
        self.record(pos, state, flags)
    }

    fn captures_trees(&self) -> bool {
        true
    }

    fn captured_states(&self) -> Vec<(BlockPos, u16)> {
        self.entries
            .iter()
            .map(|(pos, state, _)| (*pos, *state))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::memory::MemoryWorld;

    #[test]
    fn a_tree_replaces_bedrock_only_with_open_block_breaking() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(0, 64, 0);
        let of = |name: &str| plank_data::blocks::default_state(name).unwrap();
        let log = of("minecraft:oak_log");
        world.put(pos, of("minecraft:bedrock"));
        assert!(!Captured::new(&mut world).record(pos, log, UpdateFlags::ALL));
        let settings = &mut world.context().environment.unsupported;
        settings.allow_permanent_block_break_exploits = true;
        assert!(Captured::new(&mut world).record(pos, log, UpdateFlags::ALL));
    }
}
