//! Scheduled block and fluid ticks of a chunk (vanilla's `LevelChunkTicks`), recorded but never
//! run (design D9).
//!
//! Vanilla keeps two lists per chunk, `block_ticks` and `fluid_ticks`. Each holds:
//!
//! * the ticks loaded from disk, kept as saved ([`SavedTick`]: type, position, delay relative
//!   to the save, priority) until the chunk joins a ticking level (`unpack`);
//! * the ticks scheduled while the chunk is loaded ([`ScheduledTick`]: an absolute trigger tick
//!   and the level-wide "sub-tick" order that breaks ties).
//!
//! A position holds at most one tick per type: scheduling a second one is ignored
//! (`hasScheduledTick`), and that check covers the loaded ticks too.
//!
//! Tick types are numeric (M9 design D3): the `minecraft:block` registry id for block ticks
//! and the `minecraft:fluid` registry id for fluid ticks (`flowing_water` 1 and `water` 2 are
//! different types). Names exist only in the chunk codec (`plank-anvil`'s `codec::ticks`).
//!
//! Loaded ticks stay in their saved form and are written back unchanged, followed by the ticks
//! scheduled since, in sub-tick order with their delay relative to the save
//! ([`TickList::to_saved`]), which is how vanilla's `pack` orders them. The M9 operations
//! ([`TickList::peek`], [`TickList::poll`], [`TickList::unpack`], [`TickList::pack`]) have
//! simple bodies until package K1 replaces the internals with vanilla's container (a min-heap
//! and a pending list).

use std::collections::HashSet;

use plank_types::BlockPos;

/// A tick as saved in a chunk (`SavedTick`): the `i`, `x`, `y`, `z`, `t` and `p` keys of an
/// entry of `block_ticks` / `fluid_ticks`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedTick {
    /// The `minecraft:block` (or `minecraft:fluid`) registry id (`i`, by name on disk).
    pub kind: u32,
    /// The block position.
    pub pos: BlockPos,
    /// Ticks until it fires, counted from the game time of the save (`t`; may be negative).
    pub delay: i32,
    /// Priority, −3 (extremely high) to 3 (extremely low) (`p`).
    pub priority: i32,
}

/// A tick scheduled while the chunk was loaded (`ScheduledTick`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledTick {
    /// The `minecraft:block` (or `minecraft:fluid`) registry id.
    pub kind: u32,
    /// The block position.
    pub pos: BlockPos,
    /// Absolute game time at which it fires.
    pub trigger_tick: i64,
    /// Priority, −3 to 3.
    pub priority: i32,
    /// The level-wide scheduling order, which breaks ties between equal triggers and
    /// priorities and orders the saved list.
    pub sub_tick_order: i64,
}

/// One kind of scheduled ticks (blocks or fluids) of a chunk.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TickList {
    /// Ticks as loaded, in disk order.
    loaded: Vec<SavedTick>,
    /// Ticks scheduled since the load, in scheduling order.
    scheduled: Vec<ScheduledTick>,
    /// `(type, position)` of every tick above (`ticksPerPosition`).
    keys: HashSet<(u32, BlockPos)>,
}

impl TickList {
    /// No ticks.
    pub fn new() -> Self {
        Self::default()
    }

    /// The ticks of a loaded chunk, in disk order. Duplicates of one `(type, position)` are
    /// all kept and written back, like vanilla's pending list.
    pub fn from_saved(ticks: Vec<SavedTick>) -> Self {
        let keys = ticks.iter().map(|t| (t.kind, t.pos)).collect();
        Self {
            loaded: ticks,
            scheduled: Vec::new(),
            keys,
        }
    }

    /// Whether a tick of `kind` is scheduled at `pos` (`hasScheduledTick`).
    pub fn has(&self, pos: BlockPos, kind: u32) -> bool {
        self.keys.contains(&(kind, pos))
    }

    /// Schedules a tick unless one of the same type is already scheduled at its position
    /// (`LevelChunkTicks.schedule`). Returns whether it was added.
    pub fn schedule(&mut self, tick: ScheduledTick) -> bool {
        if !self.keys.insert((tick.kind, tick.pos)) {
            return false;
        }
        self.scheduled.push(tick);
        true
    }

    /// The ticks as loaded, in disk order.
    pub fn loaded(&self) -> &[SavedTick] {
        &self.loaded
    }

    /// The ticks scheduled since the load, in scheduling order.
    pub fn scheduled(&self) -> &[ScheduledTick] {
        &self.scheduled
    }

    /// Number of ticks (`count`).
    pub fn len(&self) -> usize {
        self.loaded.len() + self.scheduled.len()
    }

    /// Whether there are no ticks.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The next tick to run (`peek`): the lowest (trigger, priority, sub-tick) of the ticks
    /// scheduled or unpacked so far. Loaded ticks never run before [`TickList::unpack`].
    pub fn peek(&self) -> Option<&ScheduledTick> {
        self.scheduled
            .iter()
            .min_by_key(|t| (t.trigger_tick, t.priority, t.sub_tick_order))
    }

    /// Removes and returns the next tick to run (`poll`), with its `(type, position)` key.
    pub fn poll(&mut self) -> Option<ScheduledTick> {
        let index = self
            .scheduled
            .iter()
            .enumerate()
            .min_by_key(|(_, t)| (t.trigger_tick, t.priority, t.sub_tick_order))
            .map(|(i, _)| i)?;
        let tick = self.scheduled.remove(index);
        self.keys.remove(&(tick.kind, tick.pos));
        Some(tick)
    }

    /// `unpack(now)`: each loaded tick becomes runnable with `trigger = now + delay` and the
    /// sub-ticks −n … −1 in list order; the loaded list is dropped, so later calls do nothing.
    pub fn unpack(&mut self, now: i64) {
        let loaded = std::mem::take(&mut self.loaded);
        let count = i64::try_from(loaded.len()).unwrap_or(i64::MAX);
        for (index, tick) in (0i64..).zip(loaded) {
            self.scheduled.push(ScheduledTick {
                kind: tick.kind,
                pos: tick.pos,
                trigger_tick: now.saturating_add(i64::from(tick.delay)),
                priority: tick.priority,
                sub_tick_order: index - count,
            });
        }
    }

    /// `pack(now)`: the saved form at game time `now` ([`TickList::to_saved`]).
    pub fn pack(&self, now: i64) -> Vec<SavedTick> {
        self.to_saved(now)
    }

    /// The saved form at game time `game_time` (`pack`): the loaded ticks unchanged, then the
    /// scheduled ones by sub-tick order, each with `delay = trigger - game_time` (saturated to
    /// the `int` range).
    pub fn to_saved(&self, game_time: i64) -> Vec<SavedTick> {
        let mut scheduled: Vec<&ScheduledTick> = self.scheduled.iter().collect();
        scheduled.sort_by_key(|t| t.sub_tick_order);
        let delay = |trigger: i64| {
            let d = trigger.saturating_sub(game_time);
            i32::try_from(d).unwrap_or(if d < 0 { i32::MIN } else { i32::MAX })
        };
        self.loaded
            .iter()
            .cloned()
            .chain(scheduled.into_iter().map(|t| SavedTick {
                kind: t.kind,
                pos: t.pos,
                delay: delay(t.trigger_tick),
                priority: t.priority,
            }))
            .collect()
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
}

#[cfg(test)]
mod tests {
    use super::*;

    // Registry ids: sand 37 and gravel 40 stand for any two block types.
    const SAND: u32 = 37;
    const GRAVEL: u32 = 40;
    // `minecraft:fluid` ids.
    const WATER: u32 = 2;
    const LAVA: u32 = 4;

    fn saved(kind: u32, x: i32, delay: i32) -> SavedTick {
        SavedTick {
            kind,
            pos: BlockPos::new(x, 64, 0),
            delay,
            priority: 0,
        }
    }

    fn scheduled(kind: u32, x: i32, trigger: i64, order: i64) -> ScheduledTick {
        ScheduledTick {
            kind,
            pos: BlockPos::new(x, 64, 0),
            trigger_tick: trigger,
            priority: 0,
            sub_tick_order: order,
        }
    }

    #[test]
    fn loaded_ticks_block_duplicates_and_stay_unchanged() {
        let mut list = TickList::from_saved(vec![saved(SAND, 1, 2)]);
        assert!(list.has(BlockPos::new(1, 64, 0), SAND));
        assert!(!list.has(BlockPos::new(1, 64, 0), GRAVEL));
        assert!(!list.schedule(scheduled(SAND, 1, 100, 0)));
        assert!(list.schedule(scheduled(GRAVEL, 1, 100, 0)));
        assert_eq!(list.len(), 2);
        // Saved at game time 98: the loaded tick keeps its delay, the new one gets 2.
        assert_eq!(list.to_saved(98), [saved(SAND, 1, 2), saved(GRAVEL, 1, 2)]);
    }

    #[test]
    fn scheduled_ticks_are_saved_in_sub_tick_order() {
        let mut list = TickList::new();
        assert!(list.is_empty());
        list.schedule(scheduled(WATER, 1, 10, 7));
        list.schedule(scheduled(WATER, 2, 5, 3));
        list.schedule(scheduled(WATER, 2, 5, 9)); // same key: ignored
        let saved_ticks = list.to_saved(0);
        assert_eq!(saved_ticks, [saved(WATER, 2, 5), saved(WATER, 1, 10)]);
        assert_eq!(list.scheduled().len(), 2);
    }

    #[test]
    fn delays_saturate() {
        let mut list = TickList::new();
        list.schedule(scheduled(LAVA, 0, i64::MAX, 0));
        assert_eq!(list.to_saved(-5)[0].delay, i32::MAX);
        let mut list = TickList::new();
        list.schedule(scheduled(LAVA, 0, i64::MIN, 0));
        assert_eq!(list.to_saved(5)[0].delay, i32::MIN);
    }

    #[test]
    fn peek_poll_and_unpack_have_simple_bodies() {
        let mut list = TickList::from_saved(vec![saved(SAND, 1, 3), saved(GRAVEL, 2, 0)]);
        assert!(
            list.peek().is_none(),
            "loaded ticks never run before unpack"
        );
        list.schedule(scheduled(WATER, 3, 12, 0));
        list.unpack(10);
        assert!(list.loaded().is_empty());
        list.unpack(20);
        assert_eq!(list.len(), 3);
        // Unpacked ticks get the sub-ticks -2 and -1 in list order.
        let first = list.poll().unwrap();
        assert_eq!(
            (first.kind, first.trigger_tick, first.sub_tick_order),
            (GRAVEL, 10, -1)
        );
        assert!(!list.has(BlockPos::new(2, 64, 0), GRAVEL));
        assert_eq!(list.peek().map(|t| t.kind), Some(WATER));
        assert_eq!(list.pack(10).len(), 2);
    }
}
