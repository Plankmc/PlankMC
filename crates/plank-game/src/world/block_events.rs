//! Block events (`blockEvent`, M9 design D8, TK §1.8): an insertion-ordered set of records run
//! in phase 6a′ ([`super::level::block_events`]).
//!
//! Queuing an equal record is a no-op. In the run each record whose block is still at its
//! position calls [`BlockBehaviour::trigger_event`](crate::blocks::BlockBehaviour::trigger_event);
//! on `true` a [`WorldEvent::BlockEvent`](super::events::WorldEvent::BlockEvent) goes to the
//! outbox. Records of chunks that are not block ticking wait for a later pass. Producers:
//! pistons, note blocks, bells and the lids of chests, ender chests and shulker boxes.
//!
//! W0 stub (package K2): the queue keeps records in order and drops duplicates; nothing runs it.

use plank_types::BlockPos;

use super::BlockWorld;

/// One queued block event (`BlockEventData`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockEventRecord {
    /// The block.
    pub pos: BlockPos,
    /// The `minecraft:block` registry id of the block that queued it.
    pub block: u32,
    /// Event type (`b0`).
    pub b0: i32,
    /// Event parameter (`b1`).
    pub b1: i32,
}

/// The level's queued block events; see the module documentation.
#[derive(Debug, Clone, Default)]
pub struct BlockEvents {
    records: Vec<BlockEventRecord>,
}

impl BlockEvents {
    /// No queued events.
    pub fn new() -> Self {
        Self::default()
    }

    /// Queues a record unless an equal one is queued. Returns whether it was added.
    pub fn queue(&mut self, record: BlockEventRecord) -> bool {
        if self.records.contains(&record) {
            return false;
        }
        self.records.push(record);
        true
    }

    /// The queued records, in order.
    pub fn records(&self) -> &[BlockEventRecord] {
        &self.records
    }

    /// Number of queued records.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether nothing is queued.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}

/// `Level.blockEvent(pos, block, b0, b1)`: queues a block event for the block of `state`.
pub fn block_event(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, b0: i32, b1: i32) {
    let block = super::block_id(state);
    world
        .context()
        .block_events
        .queue(BlockEventRecord { pos, block, b0, b1 });
}
