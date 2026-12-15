//! Scheduled block and fluid ticks of a chunk: vanilla's per-chunk tick container
//! (`LevelChunkTicks`, M9 design D3).
//!
//! Vanilla keeps two containers per chunk, `block_ticks` and `fluid_ticks` ([`ScheduledTicks`]).
//! Each [`TickList`] holds:
//!
//! * the **pending** ticks: the list as loaded from disk ([`SavedTick`]: type, position, delay
//!   relative to the save, priority), never runnable, until the chunk first becomes block
//!   ticking and the level calls [`TickList::unpack`];
//! * the **queue**: a min-heap of runnable ticks ([`ScheduledTick`]: an absolute trigger tick
//!   and the level-wide "sub-tick" number that breaks ties), drained in the order (trigger,
//!   priority value, sub-tick) by [`TickList::peek`] and [`TickList::poll`];
//! * the **key set**: the `(type, position)` of every pending and queued tick
//!   (`hasScheduledTick`). Scheduling a tick whose key is present drops it, pending keys
//!   included; polling a tick removes its key.
//!
//! [`TickList::unpack`] turns every pending tick into a queued one with `trigger = now + delay`
//! and the sub-ticks −n … −1 in list order, then forgets the pending list, so later calls do
//! nothing. [`TickList::pack`] gives the saved form: the pending ticks exactly as loaded (they
//! do not age), then the queued ticks by sub-tick with `delay = trigger − now` (negative when
//! overdue, saturated to the `int` range). Duplicates inside a saved list are all kept, all
//! unpacked and all run (polling the first removes the shared key). Spike S8 confirmed each of
//! these rules on Paper.
//!
//! Tick types are numeric: the `minecraft:block` registry id for block ticks and the
//! `minecraft:fluid` registry id for fluid ticks (`flowing_water` 1 and `water` 2 are
//! different types). Names exist only in the chunk codec (`plank-anvil`'s `codec::ticks`).
//!
//! # Saving
//!
//! Each list also keeps Paper's save state (the rule of its chunk system, not vanilla's): a
//! list is **dirty** ([`TickList::is_dirty`]) when a tick was scheduled or polled since the
//! last save, or when its queue is not empty and the game time differs from the one of the
//! last save, because the saved delays are relative to the save. The first
//! [`TickList::unpack`] counts as a save at the unpack's game time, and
//! [`TickList::mark_saved`] records a save (the chunk was packed at that game time and marked
//! saved). Pending ticks never make a list dirty: they are written back exactly as loaded. The
//! chunk adds this to its own unsaved flag (`Chunk::is_unsaved_at`).
//!
//! The level's runner (`plank-game`'s `LevelTicks`) owns the cross-chunk order, the per-tick cap
//! and the "will tick this tick" set; this module is the storage only.

use std::cmp::Ordering;
use std::collections::HashSet;

use plank_types::BlockPos;

/// A tick as saved in a chunk (`SavedTick`): the `i`, `x`, `y`, `z`, `t` and `p` keys of an
/// entry of `block_ticks` / `fluid_ticks`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SavedTick {
    /// The `minecraft:block` (or `minecraft:fluid`) registry id (`i`, by name on disk).
    pub kind: u32,
    /// The block position.
    pub pos: BlockPos,
    /// Ticks until it fires, counted from the game time of the save (`t`; may be negative).
    pub delay: i32,
    /// Priority value, −3 (extremely high) to 3 (extremely low) (`p`).
    pub priority: i32,
    /// Whether this fluid tick was scheduled by a flowing state (26.3's `flowing_water` /
    /// `flowing_lava` entries); always `false` for block ticks.
    pub flowing: bool,
}

/// A runnable tick (`ScheduledTick`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledTick {
    /// The `minecraft:block` (or `minecraft:fluid`) registry id.
    pub kind: u32,
    /// The block position.
    pub pos: BlockPos,
    /// Absolute game time at which it fires.
    pub trigger_tick: i64,
    /// Priority value, −3 to 3: lower runs first among ticks of the same trigger.
    pub priority: i32,
    /// The level-wide scheduling order, which breaks ties between equal triggers and
    /// priorities and orders the saved list. Unpacked ticks have −n … −1.
    pub sub_tick_order: i64,
    /// Whether this fluid tick was scheduled by a flowing state (see [`SavedTick::flowing`]).
    pub flowing: bool,
}

/// Vanilla's drain order inside one chunk (`ScheduledTick.DRAIN_ORDER`): trigger tick, then
/// priority value, then sub-tick. Sub-ticks are unique inside one container, so the type and
/// position only make the order total for hand-built ticks (vanilla's heap would pick either).
fn drain_order(a: &ScheduledTick, b: &ScheduledTick) -> Ordering {
    (a.trigger_tick, a.priority, a.sub_tick_order)
        .cmp(&(b.trigger_tick, b.priority, b.sub_tick_order))
        .then_with(|| tie_break(a, b))
}

/// The order of the saved list (`pack`): sub-tick, ties broken like [`drain_order`].
fn save_order(a: &ScheduledTick, b: &ScheduledTick) -> Ordering {
    a.sub_tick_order
        .cmp(&b.sub_tick_order)
        .then_with(|| drain_order(a, b))
}

fn tie_break(a: &ScheduledTick, b: &ScheduledTick) -> Ordering {
    (a.kind, a.pos.x, a.pos.y, a.pos.z).cmp(&(b.kind, b.pos.x, b.pos.y, b.pos.z))
}

/// `delay = trigger − now`, saturated to the `int` range.
fn delay_at(trigger: i64, now: i64) -> i32 {
    let delay = trigger.saturating_sub(now);
    i32::try_from(delay).unwrap_or(if delay < 0 { i32::MIN } else { i32::MAX })
}

/// One kind of scheduled ticks (blocks or fluids) of a chunk; see the module documentation.
#[derive(Debug, Clone)]
pub struct TickList {
    /// The ticks as loaded, in disk order, until [`TickList::unpack`] (then empty).
    pending: Vec<SavedTick>,
    /// The runnable ticks: a binary min-heap by [`drain_order`] (`queue[0]` drains first).
    queue: Vec<ScheduledTick>,
    /// `(type, flowing, position)` of every pending and queued tick (`ticksPerPosition`).
    keys: HashSet<(u32, bool, BlockPos)>,
    /// [`TickList::unpack`] ran (vanilla's pending list is gone from then on).
    unpacked: bool,
    /// A tick was scheduled or polled since the last save.
    dirty: bool,
    /// The game time of the last save or of the unpack (`Long.MIN_VALUE` before either).
    last_saved: i64,
}

impl Default for TickList {
    fn default() -> Self {
        Self {
            pending: Vec::new(),
            queue: Vec::new(),
            keys: HashSet::new(),
            unpacked: false,
            dirty: false,
            last_saved: i64::MIN,
        }
    }
}

impl PartialEq for TickList {
    /// Equal pending lists (in order) and equal queued ticks and keys; the heap's internal
    /// layout, which depends on the insertion history, and the save state (dirty flag, last
    /// save, whether the unpack ran) do not matter.
    fn eq(&self, other: &Self) -> bool {
        if self.pending != other.pending
            || self.queue.len() != other.queue.len()
            || self.keys != other.keys
        {
            return false;
        }
        drain_sorted(&self.queue) == drain_sorted(&other.queue)
    }
}

/// The queued ticks in drain order.
fn drain_sorted(queue: &[ScheduledTick]) -> Vec<&ScheduledTick> {
    let mut ticks: Vec<&ScheduledTick> = queue.iter().collect();
    ticks.sort_by(|a, b| drain_order(a, b));
    ticks
}

impl Eq for TickList {}

impl TickList {
    /// No ticks: a new chunk's container, with an empty pending list still to unpack (like a
    /// generated chunk's).
    pub fn new() -> Self {
        Self::default()
    }

    /// The container of a loaded chunk: `ticks` become the pending list, in disk order, and
    /// their keys block new ticks of the same type at the same position. Duplicates of one
    /// `(type, position)` are all kept (and later all unpacked and run). It is not dirty.
    pub fn from_saved(ticks: Vec<SavedTick>) -> Self {
        let keys = ticks.iter().map(|t| (t.kind, t.flowing, t.pos)).collect();
        Self {
            pending: ticks,
            keys,
            ..Self::default()
        }
    }

    /// Whether a tick of `kind` is pending or queued at `pos` (`hasScheduledTick`). A tick
    /// taken by [`TickList::poll`] no longer counts.
    pub fn has(&self, pos: BlockPos, kind: u32) -> bool {
        self.keys.contains(&(kind, false, pos)) || self.keys.contains(&(kind, true, pos))
    }

    /// Queues a tick unless one of the same type is already pending or queued at its position
    /// (`LevelChunkTicks.schedule`). Returns whether it was added (the list is then dirty);
    /// whether it became the next tick to run is `peek() == Some(&tick)`.
    pub fn schedule(&mut self, tick: ScheduledTick) -> bool {
        if !self.keys.insert((tick.kind, tick.flowing, tick.pos)) {
            return false;
        }
        self.push(tick);
        self.dirty = true;
        true
    }

    /// The pending ticks, as loaded and in disk order; empty once [`TickList::unpack`] ran.
    pub fn loaded(&self) -> &[SavedTick] {
        &self.pending
    }

    /// The queued ticks in heap order (no particular order; [`TickList::peek`] and
    /// [`TickList::poll`] give the drain order).
    pub fn scheduled(&self) -> &[ScheduledTick] {
        &self.queue
    }

    /// Number of ticks, pending and queued (`count`).
    pub fn len(&self) -> usize {
        self.pending.len() + self.queue.len()
    }

    /// Whether there are no ticks.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The next tick to run (`peek`): the lowest (trigger, priority, sub-tick) of the queue.
    /// Pending ticks never run before [`TickList::unpack`].
    pub fn peek(&self) -> Option<&ScheduledTick> {
        self.queue.first()
    }

    /// Removes and returns the next tick to run (`poll`) and removes its `(type, position)`
    /// key: from now on [`TickList::has`] is `false` for it, even while a saved duplicate of
    /// it is still queued. A polled tick makes the list dirty.
    pub fn poll(&mut self) -> Option<ScheduledTick> {
        let tick = self.pop()?;
        self.keys.remove(&(tick.kind, tick.flowing, tick.pos));
        self.dirty = true;
        Some(tick)
    }

    /// `unpack(now)`: each pending tick is queued with `trigger = now + delay` and the
    /// sub-ticks −n … −1 in list order; the pending list is dropped, so later calls do
    /// nothing. Called when the chunk first becomes block ticking. The first call counts as a
    /// save at `now`, with or without pending ticks (the queued delays are what a save at
    /// `now` would write); it does not make the list dirty.
    pub fn unpack(&mut self, now: i64) {
        if self.unpacked {
            return;
        }
        self.unpacked = true;
        self.last_saved = now;
        let pending = std::mem::take(&mut self.pending);
        let count = i64::try_from(pending.len()).unwrap_or(i64::MAX);
        for (index, tick) in (0i64..).zip(pending) {
            self.keys.insert((tick.kind, tick.flowing, tick.pos));
            self.push(ScheduledTick {
                kind: tick.kind,
                pos: tick.pos,
                trigger_tick: now.saturating_add(i64::from(tick.delay)),
                priority: tick.priority,
                sub_tick_order: index - count,
                flowing: tick.flowing,
            });
        }
    }

    /// `pack(now)`: the saved form at game time `now`. First the pending ticks exactly as
    /// loaded (their delays are not re-based), then the queued ticks by sub-tick, each with
    /// `delay = trigger − now` (negative when overdue; saturated to the `int` range).
    pub fn pack(&self, now: i64) -> Vec<SavedTick> {
        let mut queued: Vec<&ScheduledTick> = self.queue.iter().collect();
        queued.sort_by(|a, b| save_order(a, b));
        self.pending
            .iter()
            .cloned()
            .chain(queued.into_iter().map(|t| SavedTick {
                kind: t.kind,
                pos: t.pos,
                delay: delay_at(t.trigger_tick, now),
                priority: t.priority,
                flowing: t.flowing,
            }))
            .collect()
    }

    /// The saved form at game time `game_time`: [`TickList::pack`].
    pub fn to_saved(&self, game_time: i64) -> Vec<SavedTick> {
        self.pack(game_time)
    }

    /// Whether the list must be saved again at game time `now`: a tick was scheduled or polled
    /// since the last save, or the queue is not empty and `now` is not the game time of the
    /// last save (or of the unpack), so the saved delays are stale. Pending ticks never count.
    pub fn is_dirty(&self, now: i64) -> bool {
        self.dirty || (!self.queue.is_empty() && now != self.last_saved)
    }

    /// Records a save at game time `now`: the list was packed at `now` ([`TickList::pack`])
    /// and its chunk marked saved, so it stays clean until a tick is scheduled or polled or
    /// the game time moves on with ticks queued.
    pub fn mark_saved(&mut self, now: i64) {
        self.dirty = false;
        self.last_saved = now;
    }

    /// Adds a tick to the heap (sift up).
    fn push(&mut self, tick: ScheduledTick) {
        self.queue.push(tick);
        let mut child = self.queue.len() - 1;
        while child > 0 {
            let parent = (child - 1) / 2;
            if drain_order(&self.queue[child], &self.queue[parent]) != Ordering::Less {
                break;
            }
            self.queue.swap(child, parent);
            child = parent;
        }
    }

    /// Removes the heap's head (last element to the root, then sift down).
    fn pop(&mut self) -> Option<ScheduledTick> {
        if self.queue.is_empty() {
            return None;
        }
        let head = self.queue.swap_remove(0);
        let len = self.queue.len();
        let mut parent = 0;
        loop {
            let left = 2 * parent + 1;
            if left >= len {
                break;
            }
            let right = left + 1;
            let smaller = if right < len
                && drain_order(&self.queue[right], &self.queue[left]) == Ordering::Less
            {
                right
            } else {
                left
            };
            if drain_order(&self.queue[smaller], &self.queue[parent]) != Ordering::Less {
                break;
            }
            self.queue.swap(parent, smaller);
            parent = smaller;
        }
        Some(head)
    }
}

/// The block and fluid ticks of a chunk.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScheduledTicks {
    /// `block_ticks`.
    pub blocks: TickList,
    /// `fluid_ticks`.
    pub fluids: TickList,
}

impl ScheduledTicks {
    /// No ticks.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether neither list has a tick.
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty() && self.fluids.is_empty()
    }

    /// [`TickList::unpack`] on both lists (blocks first, like vanilla's `unpackTicks`).
    pub fn unpack(&mut self, now: i64) {
        self.blocks.unpack(now);
        self.fluids.unpack(now);
    }

    /// Whether either list is dirty at game time `now` ([`TickList::is_dirty`]).
    pub fn is_dirty(&self, now: i64) -> bool {
        self.blocks.is_dirty(now) || self.fluids.is_dirty(now)
    }

    /// [`TickList::mark_saved`] on both lists.
    pub fn mark_saved(&mut self, now: i64) {
        self.blocks.mark_saved(now);
        self.fluids.mark_saved(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    // Registry ids: sand 37, gravel 40 and a repeater 99 stand for any block types.
    const SAND: u32 = 37;
    const GRAVEL: u32 = 40;
    const REPEATER: u32 = 99;
    // `minecraft:fluid` ids.
    const FLOWING_WATER: u32 = 1;
    const WATER: u32 = 2;
    const LAVA: u32 = 4;

    fn at(x: i32) -> BlockPos {
        BlockPos::new(x, 64, 0)
    }

    fn saved(kind: u32, x: i32, delay: i32, priority: i32) -> SavedTick {
        SavedTick {
            kind,
            pos: at(x),
            delay,
            priority,
            flowing: false,
        }
    }

    fn queued(kind: u32, x: i32, trigger: i64, priority: i32, order: i64) -> ScheduledTick {
        ScheduledTick {
            kind,
            pos: at(x),
            trigger_tick: trigger,
            priority,
            sub_tick_order: order,
            flowing: false,
        }
    }

    fn drain(list: &mut TickList) -> Vec<ScheduledTick> {
        std::iter::from_fn(|| list.poll()).collect()
    }

    fn xs(ticks: &[ScheduledTick]) -> Vec<i32> {
        ticks.iter().map(|t| t.pos.x).collect()
    }

    #[test]
    fn drain_order_trigger_priority_subtick() {
        let mut list = TickList::new();
        // (x, trigger, priority, sub-tick), scheduled in a scrambled order.
        let ticks = [
            (1, 12, -3, 0), // a later trigger loses to any priority
            (2, 10, 0, 5),
            (3, 10, -1, 9), // a lower priority value beats an earlier sub-tick
            (4, 10, 0, 2),
            (5, 9, 3, 7), // the earliest trigger first, whatever its priority
            (6, 10, -1, 4),
            (7, 11, 0, 1),
        ];
        for (x, trigger, priority, order) in ticks {
            assert!(list.schedule(queued(SAND, x, trigger, priority, order)));
        }
        assert_eq!(list.peek().map(|t| t.pos.x), Some(5));
        assert_eq!(list.len(), 7);
        let order = drain(&mut list);
        assert_eq!(xs(&order), [5, 6, 3, 4, 2, 7, 1]);
        assert!(list.is_empty());
        assert!(list.peek().is_none());
        assert!(list.poll().is_none());
    }

    #[test]
    fn drain_order_holds_for_many_ticks() {
        // A larger mix exercises the heap: the drain equals a sort by (trigger, priority,
        // sub-tick).
        let mut list = TickList::new();
        let mut expected = Vec::new();
        for i in 0..200i64 {
            let trigger = (i * 7919) % 23;
            let priority = i32::try_from((i * 31) % 7).unwrap() - 3;
            let x = i32::try_from(i).unwrap();
            let tick = queued(SAND, x, trigger, priority, i);
            expected.push(tick.clone());
            list.schedule(tick);
        }
        expected.sort_by_key(|t| (t.trigger_tick, t.priority, t.sub_tick_order));
        assert_eq!(drain(&mut list), expected);
    }

    #[test]
    fn poll_removes_key() {
        let mut list = TickList::new();
        assert!(list.schedule(queued(SAND, 1, 5, 0, 0)));
        assert!(list.has(at(1), SAND));
        assert!(!list.has(at(1), GRAVEL));
        assert!(
            !list.schedule(queued(SAND, 1, 3, 0, 1)),
            "same key: dropped"
        );
        assert_eq!(list.len(), 1);
        let tick = list.poll().unwrap();
        assert_eq!((tick.trigger_tick, tick.sub_tick_order), (5, 0));
        assert!(!list.has(at(1), SAND));
        // The key is free again: a block may schedule itself from its own tick.
        assert!(list.schedule(queued(SAND, 1, 8, 0, 2)));
        assert!(list.has(at(1), SAND));
    }

    #[test]
    fn pending_blocks_duplicates() {
        let mut list = TickList::from_saved(vec![saved(SAND, 1, 2, 0), saved(WATER, 2, 5, 0)]);
        assert!(list.has(at(1), SAND));
        assert!(list.has(at(2), WATER));
        assert!(!list.has(at(1), GRAVEL));
        assert_eq!(list.len(), 2);
        // Pending ticks never run before the unpack.
        assert!(list.peek().is_none());
        assert!(list.poll().is_none());
        assert!(
            list.has(at(1), SAND),
            "polling nothing keeps the pending keys"
        );
        // A new tick on a pending key is dropped (S8: the second farmland tick at A).
        assert!(!list.schedule(queued(SAND, 1, 100, 0, 0)));
        // `water` and `flowing_water` are different types.
        assert!(list.schedule(queued(FLOWING_WATER, 2, 100, 0, 1)));
        assert!(list.schedule(queued(GRAVEL, 1, 100, 0, 2)));
        assert_eq!(list.len(), 4);
        // Saved at game time 98: the pending ticks keep their delays, the new ones get 2.
        assert_eq!(
            list.pack(98),
            [
                saved(SAND, 1, 2, 0),
                saved(WATER, 2, 5, 0),
                saved(FLOWING_WATER, 2, 2, 0),
                saved(GRAVEL, 1, 2, 0),
            ]
        );
    }

    #[test]
    fn unpack_negative_subticks_in_list_order() {
        let mut list = TickList::from_saved(vec![
            saved(SAND, 1, 5, 0),
            saved(SAND, 2, -2, 0),
            saved(REPEATER, 3, 0, -1),
            saved(SAND, 4, 0, 0),
        ]);
        // Queued before the unpack (sub-tick 0, trigger 100): it drains after the unpacked
        // ticks of the same trigger and priority.
        assert!(list.schedule(queued(GRAVEL, 5, 100, 0, 0)));
        list.unpack(100);
        assert!(list.loaded().is_empty());
        assert_eq!(list.len(), 5);
        let order = drain(&mut list);
        let summary: Vec<(i32, i64, i32, i64)> = order
            .iter()
            .map(|t| (t.pos.x, t.trigger_tick, t.priority, t.sub_tick_order))
            .collect();
        assert_eq!(
            summary,
            [
                (2, 98, 0, -3),   // overdue: earliest trigger
                (3, 100, -1, -2), // trigger 100, priority −1
                (4, 100, 0, -1),  // trigger 100, list order before the queued tick
                (5, 100, 0, 0),
                (1, 105, 0, -4),
            ]
        );
    }

    #[test]
    fn unpack_only_once() {
        let mut list = TickList::from_saved(vec![saved(SAND, 1, 3, 0), saved(GRAVEL, 2, 0, 0)]);
        list.unpack(10);
        assert!(list.loaded().is_empty());
        let before = list.clone();
        list.unpack(20);
        assert_eq!(list, before, "a second unpack changes nothing");
        assert_eq!(list.len(), 2);
        let first = list.poll().unwrap();
        assert_eq!(
            (first.kind, first.trigger_tick, first.sub_tick_order),
            (GRAVEL, 10, -1)
        );
        assert!(!list.has(at(2), GRAVEL));
        assert_eq!(
            list.peek().map(|t| (t.kind, t.trigger_tick)),
            Some((SAND, 13))
        );
        // A fresh container has nothing to unpack.
        let mut empty = TickList::new();
        empty.unpack(5);
        assert!(empty.is_empty());
    }

    #[test]
    fn pack_pending_then_queue_by_subtick() {
        // Spike S8's chunk F, reloaded and kept out of block ticking: the six pending ticks
        // keep their saved `t` six game ticks later; E, scheduled with trigger Gr + 5, follows
        // with `t = −1`.
        let pending = vec![
            saved(REPEATER, 3, -1, -1), // R1
            saved(SAND, 9, -2, 0),      // A
            saved(SAND, 6, -2, 0),      // B
            saved(SAND, 61, 0, 0),      // C
            saved(SAND, 91, 1, 0),      // D
            saved(REPEATER, 31, 2, -1), // R2
        ];
        let gr = 500;
        let mut list = TickList::from_saved(pending.clone());
        assert!(list.schedule(queued(SAND, 69, gr + 5, 0, 40)));
        let mut expected = pending.clone();
        expected.push(saved(SAND, 69, -1, 0));
        assert_eq!(list.pack(gr + 6), expected);

        // Queued ticks are written by sub-tick, not by trigger or priority.
        let mut list = TickList::new();
        list.schedule(queued(SAND, 1, 10, 0, 5));
        list.schedule(queued(REPEATER, 2, 3, -1, 9));
        list.schedule(queued(SAND, 3, 7, 0, 1));
        assert_eq!(
            list.pack(0),
            [
                saved(SAND, 3, 7, 0),
                saved(SAND, 1, 10, 0),
                saved(REPEATER, 2, 3, -1)
            ]
        );
        assert_eq!(list.to_saved(0), list.pack(0));

        // S8's first version: everything queued in a loaded chunk that does not tick keeps
        // its trigger, so six ticks later every `t` is six lower.
        let mut list = TickList::from_saved(pending.clone());
        list.unpack(gr);
        let at_six: Vec<i32> = list.pack(gr + 6).iter().map(|t| t.delay).collect();
        assert_eq!(at_six, [-7, -8, -8, -6, -5, -4]);
    }

    #[test]
    fn delays_saturate_and_go_negative() {
        let mut list = TickList::new();
        list.schedule(queued(LAVA, 0, i64::MAX, 0, 0));
        list.schedule(queued(LAVA, 1, i64::MIN, 0, 1));
        list.schedule(queued(LAVA, 2, 40, 0, 2));
        list.schedule(queued(LAVA, 3, 50, 0, 3));
        let delays: Vec<i32> = list.pack(45).iter().map(|t| t.delay).collect();
        assert_eq!(delays, [i32::MAX, i32::MIN, -5, 5]);
        assert_eq!(list.pack(i64::MIN)[0].delay, i32::MAX);
        assert_eq!(list.pack(i64::MAX)[1].delay, i32::MIN);
        // Unpacking saturates as well.
        let mut list = TickList::from_saved(vec![saved(LAVA, 0, i32::MAX, 0)]);
        list.unpack(i64::MAX - 1);
        assert_eq!(list.peek().map(|t| t.trigger_tick), Some(i64::MAX));
    }

    #[test]
    fn saved_duplicates_all_unpack() {
        let mut list = TickList::from_saved(vec![
            saved(SAND, 1, 1, 0),
            saved(GRAVEL, 2, 1, 0),
            saved(SAND, 1, 3, 0),
        ]);
        assert_eq!(list.len(), 3);
        assert!(list.has(at(1), SAND));
        // Both copies are written back before the unpack.
        assert_eq!(list.pack(0).len(), 3);
        list.unpack(0);
        assert_eq!(list.len(), 3);
        let first = list.poll().unwrap();
        assert_eq!((first.kind, first.trigger_tick), (SAND, 1));
        // Polling the first copy removes the shared key while the second is still queued.
        assert!(!list.has(at(1), SAND));
        assert_eq!(list.len(), 2);
        assert_eq!(list.poll().map(|t| t.kind), Some(GRAVEL));
        let second = list.poll().unwrap();
        assert_eq!(
            (second.kind, second.pos, second.trigger_tick),
            (SAND, at(1), 3)
        );
        assert!(list.is_empty());
    }

    #[test]
    fn both_lists_unpack_together() {
        let mut ticks = ScheduledTicks {
            blocks: TickList::from_saved(vec![saved(SAND, 1, 2, 0)]),
            fluids: TickList::from_saved(vec![saved(WATER, 1, 5, 0)]),
        };
        assert!(!ticks.is_empty());
        ticks.unpack(10);
        assert_eq!(ticks.blocks.peek().map(|t| t.trigger_tick), Some(12));
        assert_eq!(ticks.fluids.peek().map(|t| t.trigger_tick), Some(15));
        assert!(ScheduledTicks::new().is_empty());
    }

    #[test]
    fn dirty_after_schedule_and_poll_only() {
        let mut list = TickList::new();
        assert!(!list.is_dirty(0), "a new list is clean");
        assert!(list.schedule(queued(SAND, 1, 10, 0, 0)));
        assert!(list.is_dirty(0), "scheduled");
        list.mark_saved(0);
        assert!(!list.is_dirty(0), "saved at 0");
        // A dropped tick (same key) changes nothing.
        assert!(!list.schedule(queued(SAND, 1, 12, 0, 1)));
        assert!(!list.is_dirty(0));
        // Peeking and asking change nothing.
        assert!(list.peek().is_some());
        assert!(list.has(at(1), SAND));
        assert!(!list.is_dirty(0));
        // Polling does, even when the queue is then empty.
        assert!(list.poll().is_some());
        assert!(list.is_empty());
        assert!(list.is_dirty(0), "polled");
        list.mark_saved(0);
        assert!(!list.is_dirty(0));
        // Polling an empty queue does not.
        assert!(list.poll().is_none());
        assert!(!list.is_dirty(0));
    }

    #[test]
    fn queued_ticks_are_dirty_once_the_game_time_moves() {
        let mut list = TickList::new();
        list.schedule(queued(SAND, 1, 50, 0, 0));
        list.mark_saved(10);
        // Saved at 10: clean at 10, stale at any other game time (the delays moved).
        assert!(!list.is_dirty(10));
        assert!(list.is_dirty(11));
        assert!(list.is_dirty(9));
        // A save at 11 makes 11 the clean time.
        list.mark_saved(11);
        assert!(!list.is_dirty(11));
        assert!(list.is_dirty(12));
        // An empty queue never goes stale.
        let mut empty = TickList::new();
        empty.mark_saved(10);
        assert!(!empty.is_dirty(10));
        assert!(!empty.is_dirty(1_000));
    }

    #[test]
    fn pending_ticks_never_make_a_list_dirty() {
        let list = TickList::from_saved(vec![saved(SAND, 1, 5, 0), saved(WATER, 2, 0, 0)]);
        assert!(!list.is_dirty(0));
        assert!(!list.is_dirty(i64::MAX));
        assert!(!list.is_dirty(i64::MIN));
    }

    #[test]
    fn unpack_counts_as_a_save_at_its_game_time() {
        // A frozen server: unpacked at 100 and saved at 100 has nothing to rewrite.
        let mut list = TickList::from_saved(vec![saved(SAND, 1, 5, 0), saved(GRAVEL, 2, 0, 0)]);
        list.unpack(100);
        assert_eq!(list.len(), 2);
        assert!(
            !list.is_dirty(100),
            "no tick scheduled or polled, no time passed"
        );
        assert!(list.is_dirty(101), "one tick later the delays are stale");
        // Only the first unpack counts.
        list.mark_saved(101);
        list.unpack(200);
        assert!(!list.is_dirty(101));
        assert!(list.is_dirty(200));
        // An unpack without pending ticks also records its game time, so ticks queued before
        // it and saved since are clean at the unpack's game time.
        let mut list = TickList::new();
        list.schedule(queued(SAND, 1, 50, 0, 0));
        list.mark_saved(10);
        list.unpack(20);
        assert!(!list.is_dirty(20));
        assert!(list.is_dirty(10));
        // The unpack itself never makes a list dirty.
        let mut list = TickList::from_saved(vec![saved(SAND, 1, 5, 0)]);
        list.unpack(7);
        assert!(!list.is_dirty(7));
    }

    #[test]
    fn both_lists_share_the_save_state() {
        let mut ticks = ScheduledTicks::new();
        assert!(!ticks.is_dirty(0));
        ticks.fluids.schedule(queued(WATER, 1, 5, 0, 0));
        assert!(ticks.is_dirty(0), "one dirty list makes both dirty");
        ticks.mark_saved(0);
        assert!(!ticks.blocks.is_dirty(0) && !ticks.fluids.is_dirty(0));
        assert!(ticks.is_dirty(1), "the fluid queue goes stale");
        ticks.blocks.schedule(queued(SAND, 1, 5, 0, 1));
        ticks.mark_saved(1);
        assert!(!ticks.is_dirty(1));
        // Equality ignores the save state.
        let mut other = ticks.clone();
        other.mark_saved(50);
        assert_eq!(ticks, other);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        /// Equality ignores the heap layout: the same ticks in any scheduling order compare
        /// equal and drain identically.
        #[test]
        fn equality_ignores_scheduling_order(
            ticks in proptest::collection::vec((-5i64..5, -3i32..=3), 0..40),
            seed in any::<u64>(),
        ) {
            // One position per tick (distinct keys), sub-tick = index.
            let ticks: Vec<ScheduledTick> = (0i32..)
                .zip(ticks)
                .map(|(x, (trigger, priority))| queued(SAND, x, trigger, priority, i64::from(x)))
                .collect();
            let mut shuffled = ticks.clone();
            // A deterministic shuffle from the seed (xorshift).
            let mut state = seed | 1;
            for i in (1..shuffled.len()).rev() {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let bound = u64::try_from(i + 1).unwrap();
                let j = usize::try_from(state % bound).unwrap();
                shuffled.swap(i, j);
            }
            let mut a = TickList::new();
            let mut b = TickList::new();
            for (x, y) in ticks.into_iter().zip(shuffled) {
                prop_assert!(a.schedule(x));
                prop_assert!(b.schedule(y));
            }
            prop_assert_eq!(&a, &b);
            prop_assert_eq!(a.pack(0), b.pack(0));
            prop_assert_eq!(drain(&mut a), drain(&mut b));
        }
    }
}
