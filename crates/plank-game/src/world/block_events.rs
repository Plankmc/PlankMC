//! Block events (`blockEvent`, M9 design D8, TK §1.8): an insertion-ordered set of records run
//! in phase 6a′ ([`super::level::block_events`]).
//!
//! Queuing an equal record is a no-op (vanilla's linked hash set), but a record equal to one
//! that already ran is a new one. [`run`] takes the first record until none is left: a record
//! whose chunk is not block ticking is parked and put back at the end after the pass (records
//! are never saved); otherwise, while the block at its position is still the record's block,
//! [`BlockBehaviour::trigger_event`](crate::blocks::BlockBehaviour::trigger_event) runs and,
//! on `true`, a [`WorldEvent::BlockEvent`] goes to the outbox (the application sends it to the
//! players within 64 blocks). Records queued while running run in the same pass. Producers:
//! pistons, note blocks, bells and the lids of chests, ender chests and shulker boxes.

use std::collections::HashSet;

use plank_types::BlockPos;

use super::BlockWorld;
use super::events::WorldEvent;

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
    /// The records in insertion order; those before `head` were taken.
    records: Vec<BlockEventRecord>,
    /// The first record still queued.
    head: usize,
    /// The queued records (the set part of the linked hash set).
    queued: HashSet<BlockEventRecord>,
}

impl BlockEvents {
    /// No queued events.
    pub fn new() -> Self {
        Self::default()
    }

    /// Queues a record unless an equal one is queued. Returns whether it was added.
    pub fn queue(&mut self, record: BlockEventRecord) -> bool {
        if !self.queued.insert(record) {
            return false;
        }
        self.records.push(record);
        true
    }

    /// Takes the first queued record (`removeFirst`).
    pub fn take_first(&mut self) -> Option<BlockEventRecord> {
        let record = *self.records.get(self.head)?;
        self.head += 1;
        self.queued.remove(&record);
        if self.head == self.records.len() {
            self.records.clear();
            self.head = 0;
        } else if self.head >= 64 && self.head * 2 >= self.records.len() {
            self.records.drain(..self.head);
            self.head = 0;
        }
        Some(record)
    }

    /// The queued records, in order.
    pub fn records(&self) -> &[BlockEventRecord] {
        &self.records[self.head..]
    }

    /// Number of queued records.
    pub fn len(&self) -> usize {
        self.records.len() - self.head
    }

    /// Whether nothing is queued.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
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

/// `ServerLevel.runBlockEvents`; see the module documentation.
pub fn run(world: &mut dyn BlockWorld) {
    let mut parked = Vec::new();
    while let Some(record) = world.context().block_events.take_first() {
        if !world.is_block_ticking(record.pos.chunk()) {
            parked.push(record);
            continue;
        }
        let state = world.state(record.pos);
        if super::block_id(state) != record.block {
            continue;
        }
        let behaviour = world.behaviour();
        if behaviour.trigger_event(world, state, record.pos, record.b0, record.b1) {
            // The packet writes both parameters as bytes.
            world.context().events.push(WorldEvent::BlockEvent {
                pos: record.pos,
                block: record.block,
                b0: record.b0.to_le_bytes()[0],
                b1: record.b1.to_le_bytes()[0],
            });
        }
    }
    let events = &mut world.context().block_events;
    for record in parked {
        events.queue(record);
    }
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::default_state;

    use super::*;
    use crate::world::level;
    use crate::world::memory::MemoryWorld;
    use crate::world::memory::script::{Call, Scripted};

    fn note_block() -> u16 {
        default_state("minecraft:note_block").unwrap()
    }

    fn record(pos: BlockPos, b0: i32, b1: i32) -> BlockEventRecord {
        BlockEventRecord {
            pos,
            block: crate::world::block_id(note_block()),
            b0,
            b1,
        }
    }

    /// The `block_event`s in the outbox, drained.
    fn sent(world: &mut MemoryWorld) -> Vec<(BlockPos, u8, u8)> {
        world
            .context()
            .events
            .drain()
            .filter_map(|event| match event {
                WorldEvent::BlockEvent { pos, b0, b1, .. } => Some((pos, b0, b1)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn block_events_dedup_append_defer() {
        let p1 = BlockPos::new(1, 64, 1);
        let p2 = BlockPos::new(2, 64, 1);
        let p3 = BlockPos::new(20, 64, 1); // another chunk
        let scripted = Scripted::leak(move |world, call| {
            if call == Call::Event(p1, 1, 0) {
                block_event(world, p2, note_block(), 2, 0);
            }
            true
        });
        let mut world = MemoryWorld::with_behaviour(scripted);
        for pos in [p1, p2, p3] {
            world.put(pos, note_block());
        }
        world.set_ticking(p3.chunk(), false);
        block_event(&mut world, p1, note_block(), 1, 0);
        block_event(&mut world, p3, note_block(), 0, 0);
        block_event(&mut world, p1, note_block(), 1, 0); // equal: no-op
        assert_eq!(
            world.context_ref().block_events.records(),
            [record(p1, 1, 0), record(p3, 0, 0)]
        );

        level::block_events(&mut world);
        // P2's record, queued while running, ran in the same pass; P3's chunk does not tick.
        assert_eq!(
            scripted.take(),
            [Call::Event(p1, 1, 0), Call::Event(p2, 2, 0)]
        );
        assert_eq!(sent(&mut world), [(p1, 1, 0), (p2, 2, 0)]);
        assert_eq!(
            world.context_ref().block_events.records(),
            [record(p3, 0, 0)]
        );
        assert!(!world.context_ref().handling_tick);

        // An event equal to one that already ran is a new one; the parked one runs first once
        // its chunk ticks.
        assert!(world.context().block_events.queue(record(p1, 1, 0)));
        world.set_ticking(p3.chunk(), true);
        level::block_events(&mut world);
        assert_eq!(
            scripted.take(),
            [
                Call::Event(p3, 0, 0),
                Call::Event(p1, 1, 0),
                Call::Event(p2, 2, 0)
            ]
        );
        assert_eq!(sent(&mut world), [(p3, 0, 0), (p1, 1, 0), (p2, 2, 0)]);
        assert!(world.context_ref().block_events.is_empty());
    }

    #[test]
    fn handler_false_sends_nothing() {
        let p1 = BlockPos::new(-3, 70, 5);
        let p2 = BlockPos::new(-4, 70, 5);
        // Event type 0 is refused.
        let scripted = Scripted::leak(|_, call| !matches!(call, Call::Event(_, 0, _)));
        let mut world = MemoryWorld::with_behaviour(scripted);
        world.put(p1, note_block());
        world.put(p2, note_block());
        block_event(&mut world, p1, note_block(), 0, 0);
        block_event(&mut world, p2, note_block(), 1, 0);
        block_event(&mut world, p1, note_block(), 1, 300);
        // P2's block changed before the run: its handler is not called.
        world.put(p2, default_state("minecraft:stone").unwrap());
        level::block_events(&mut world);
        assert_eq!(
            scripted.take(),
            [Call::Event(p1, 0, 0), Call::Event(p1, 1, 300)]
        );
        // Only the accepted event is sent, its parameters as bytes.
        assert_eq!(sent(&mut world), [(p1, 1, 44)]);
        assert!(world.context_ref().block_events.is_empty());
    }

    #[test]
    fn queue_compacts_taken_records() {
        let mut events = BlockEvents::new();
        let at = |x| record(BlockPos::new(x, 0, 0), 0, 0);
        for x in 0..200 {
            assert!(events.queue(at(x)));
        }
        for x in 0..150 {
            assert_eq!(events.take_first(), Some(at(x)));
        }
        assert_eq!(events.len(), 50);
        assert_eq!(events.records()[0], at(150));
        // A taken record may be queued again.
        assert!(events.queue(at(3)));
        assert!(!events.queue(at(160)));
        assert_eq!(events.records().last(), Some(&at(3)));
    }
}
