//! `LevelTicks`: the level's runner for one kind of scheduled ticks (M9 design D4, TK §1.5.3).
//!
//! The tick containers stay in the chunks ([`plank_world::TickList`], one per kind); the runner
//! keeps what vanilla's `LevelTicks` keeps beside them:
//!
//! * the registered chunks (Ready chunks, D5) and, per registered chunk with a runnable tick,
//!   the trigger of its head (`nextTickForContainer`). [`super::schedule_tick`] updates it when
//!   a new tick becomes its chunk's head ([`LevelTicks::head_scheduled`]);
//! * during a run, the collected ticks not yet run, and the lazily built set behind
//!   [`LevelTicks::will_tick_this_tick`].
//!
//! [`run`] is one game tick of one kind (vanilla's `LevelTicks.tick`):
//!
//! 1. **select**: every chunk whose indexed trigger is due is examined: a container that is
//!    gone or empty loses its entry, one whose head is not due after all gets the head's
//!    trigger, and one whose head is due goes to the merge queue (losing its entry) when the
//!    chunk is block ticking — a due chunk that is not ticking keeps its entry;
//! 2. **drain**, while fewer than the cap are collected: the best chunk (by its head's
//!    priority, then sub-tick) yields its head and keeps yielding while its next head is due
//!    and still better than the next chunk's head; it goes back to the queue if its new head
//!    is due and the cap allows, otherwise its entry gets the new head's trigger. This is a
//!    k-way merge: each chunk yields in its own drain order (trigger, priority, sub-tick),
//!    chunks interleave by (priority, sub-tick);
//! 3. **leftovers**: chunks still queued when the cap is reached get their entry back (their
//!    heads stay overdue and compete next tick);
//! 4. **run**: the collected ticks in order. A block tick runs
//!    [`BlockBehaviour::tick`](crate::blocks::BlockBehaviour::tick) only while the block at
//!    its position is still the tick's block; a fluid tick runs
//!    [`BlockBehaviour::fluid_tick`](crate::blocks::BlockBehaviour::fluid_tick) only while the
//!    position's fluid is exactly the tick's (`water` is not `flowing_water`). Mismatches are
//!    consumed silently.
//!
//! Ties of (priority, sub-tick) between chunks — possible only for unpacked saved ticks,
//! whose sub-ticks are −n … −1 per chunk — are broken by ascending packed
//! [`ChunkPos`](ChunkPos::pack) (a lead decision; vanilla's order there comes from its priority
//! queue and hash map: a known difference).

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::sync::OnceLock;

use plank_types::{BlockPos, ChunkPos};
use plank_world::{ScheduledTick, ScheduledTicks, TickList};

use super::TickKind;
use crate::fluids;
use crate::world::{BlockWorld, WorldContext, block_id};

/// The default of `plank.toml [ticks] max-block-ticks` and `max-fluid-ticks` (D4).
pub const DEFAULT_MAX_TICKS: usize = 65_536;

/// One kind's runner; see the module documentation.
#[derive(Debug, Clone)]
pub struct LevelTicks {
    /// How many ticks one game tick may run (at least 1).
    cap: usize,
    /// The chunks whose containers are registered (Ready chunks, D5).
    registered: HashSet<ChunkPos>,
    /// `nextTickForContainer`: the trigger of each registered chunk's head, when it has one.
    next_trigger: HashMap<ChunkPos, i64>,
    /// `toRunThisTick`: the collected ticks that have not run yet.
    to_run: VecDeque<ScheduledTick>,
    /// `alreadyRunThisTick`: the collected ticks taken to run during this run.
    already_run: Vec<ScheduledTick>,
    /// `toRunThisTickSet`: `(type, position)` of `to_run`, built on the first query.
    will_tick: OnceLock<HashSet<(u32, BlockPos)>>,
}

impl Default for LevelTicks {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_TICKS)
    }
}

impl LevelTicks {
    /// A runner that runs at most `cap` ticks per game tick (at least one).
    pub fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            registered: HashSet::new(),
            next_trigger: HashMap::new(),
            to_run: VecDeque::new(),
            already_run: Vec::new(),
            will_tick: OnceLock::new(),
        }
    }

    /// The per-tick cap.
    pub fn cap(&self) -> usize {
        self.cap
    }

    /// Changes the per-tick cap (`plank.toml [ticks]`; at least one).
    pub fn set_cap(&mut self, cap: usize) {
        self.cap = cap.max(1);
    }

    /// Registers (or re-indexes) the tick container of `chunk`: its next trigger is read from
    /// `ticks`' head (`addContainer`). The app calls it when the chunk becomes Ready and again
    /// after it unpacked the chunk's saved ticks (D5); pending ticks have no head yet.
    pub fn register_chunk(&mut self, chunk: ChunkPos, ticks: &TickList) {
        self.registered.insert(chunk);
        if let Some(head) = ticks.peek() {
            self.next_trigger.insert(chunk, head.trigger_tick);
        }
    }

    /// Forgets the container of `chunk` (the chunk unloads; its ticks are saved with it).
    pub fn unregister_chunk(&mut self, chunk: ChunkPos) {
        self.registered.remove(&chunk);
        self.next_trigger.remove(&chunk);
    }

    /// Whether the container of `chunk` is registered.
    pub fn is_registered(&self, chunk: ChunkPos) -> bool {
        self.registered.contains(&chunk)
    }

    /// The indexed trigger of `chunk`'s head (`None`: no runnable tick indexed).
    pub fn next_trigger(&self, chunk: ChunkPos) -> Option<i64> {
        self.next_trigger.get(&chunk).copied()
    }

    /// A tick with trigger `trigger` was scheduled in `chunk` and became the head of its
    /// container: the index follows when the chunk is registered (vanilla's
    /// `chunkScheduleUpdater`; an unregistered container is read again when it registers).
    pub fn head_scheduled(&mut self, chunk: ChunkPos, trigger: i64) {
        if self.registered.contains(&chunk) {
            self.next_trigger.insert(chunk, trigger);
        }
    }

    /// `willTickThisTick(pos, type)`: the tick was collected by this tick's run and has not
    /// run yet (a tick that is running no longer counts).
    pub fn will_tick_this_tick(&self, pos: BlockPos, type_id: u32) -> bool {
        if self.to_run.is_empty() {
            return false;
        }
        self.will_tick
            .get_or_init(|| self.to_run.iter().map(|t| (t.kind, t.pos)).collect())
            .contains(&(type_id, pos))
    }

    /// Number of collected ticks that have not run yet (zero outside a run).
    pub fn collected(&self) -> usize {
        self.to_run.len()
    }

    /// This run's ticks, in the order `copyAreaFrom` reads them: those already taken to run
    /// (the running one included), then those still waiting. Empty outside a run.
    pub fn in_flight(&self) -> impl Iterator<Item = &ScheduledTick> {
        self.already_run.iter().chain(&self.to_run)
    }

    /// The next collected tick to run (`runCollectedTicks`): it leaves the will-tick set, and
    /// the set is rebuilt on the next query once it runs empty.
    fn next_to_run(&mut self) -> Option<ScheduledTick> {
        let tick = self.to_run.pop_front()?;
        self.already_run.push(tick.clone());
        if let Some(set) = self.will_tick.get_mut() {
            set.remove(&(tick.kind, tick.pos));
            if set.is_empty() {
                self.will_tick = OnceLock::new();
            }
        }
        Some(tick)
    }

    /// `cleanupAfterTick`.
    fn cleanup(&mut self) {
        self.to_run.clear();
        self.already_run.clear();
        self.will_tick = OnceLock::new();
    }
}

/// The runner of `kind` in `context`.
pub(super) fn runner(context: &mut WorldContext, kind: TickKind) -> &mut LevelTicks {
    match kind {
        TickKind::Block => &mut context.block_ticks,
        TickKind::Fluid => &mut context.fluid_ticks,
    }
}

/// The container of `kind` in a chunk's ticks.
pub(super) fn list(ticks: &ScheduledTicks, kind: TickKind) -> &TickList {
    match kind {
        TickKind::Block => &ticks.blocks,
        TickKind::Fluid => &ticks.fluids,
    }
}

/// The container of `kind` in a chunk's ticks, mutable.
pub(super) fn list_mut(ticks: &mut ScheduledTicks, kind: TickKind) -> &mut TickList {
    match kind {
        TickKind::Block => &mut ticks.blocks,
        TickKind::Fluid => &mut ticks.fluids,
    }
}

/// A block of `chunk` (the tick accessors of [`BlockWorld`] take block positions).
fn origin(chunk: ChunkPos) -> BlockPos {
    BlockPos::new(chunk.min_block_x(), 0, chunk.min_block_z())
}

/// A chunk in the merge queue, ordered by its head's (priority, sub-tick), then by packed
/// chunk position (the tie-break of D4). `trigger` never decides: the keys are unique.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Head {
    priority: i32,
    sub_tick: i64,
    key: i64,
    trigger: i64,
    chunk: ChunkPos,
}

impl Head {
    fn of(tick: &ScheduledTick, chunk: ChunkPos) -> Self {
        Self {
            priority: tick.priority,
            sub_tick: tick.sub_tick_order,
            key: chunk.pack(),
            trigger: tick.trigger_tick,
            chunk,
        }
    }

    /// The merge order (priority, sub-tick, chunk key).
    fn order(&self) -> (i32, i64, i64) {
        (self.priority, self.sub_tick, self.key)
    }
}

/// `LevelTicks.tick` for `kind` at the world's game time; see the module documentation.
pub fn run(world: &mut dyn BlockWorld, kind: TickKind) {
    begin(world, kind);
    while step(world, kind) {}
    finish(world, kind);
}

/// Steps 1–3 of [`run`]: collect this tick's due ticks into the runner's run list. The
/// application drives [`step`] itself when a tick's inline work must happen between two
/// scheduled ticks (a command block's run), then [`finish`].
pub fn begin(world: &mut dyn BlockWorld, kind: TickKind) {
    let now = world.game_time();
    collect(world, kind, now);
}

/// Step 4 for the next collected tick; `false` when none is left.
pub fn step(world: &mut dyn BlockWorld, kind: TickKind) -> bool {
    let Some(tick) = runner(world.context(), kind).next_to_run() else {
        return false;
    };
    dispatch(world, kind, &tick);
    true
}

/// Whether the next [`step`] of the block kind runs a command block's tick.
pub fn next_is_command_block(world: &mut dyn BlockWorld) -> bool {
    let Some(tick) = runner(world.context(), TickKind::Block).to_run.front() else {
        return false;
    };
    let (kind, pos) = (tick.kind, tick.pos);
    let state = world.state(pos);
    block_id(state) == kind && crate::blocks::command_block::is_command_block(state)
}

/// `cleanupAfterTick`: forget the run list (ticks that did not run are gone, as vanilla).
pub fn finish(world: &mut dyn BlockWorld, kind: TickKind) {
    runner(world.context(), kind).cleanup();
}

/// Steps 1–3 of the run: select the due ticking chunks, merge their due ticks up to the cap,
/// re-index what is left. The collected ticks join the runner's run list.
fn collect(world: &mut dyn BlockWorld, kind: TickKind, now: i64) {
    let cap = runner(world.context(), kind).cap;
    let mut due: Vec<ChunkPos> = runner(world.context(), kind)
        .next_trigger
        .iter()
        .filter(|&(_, &trigger)| trigger <= now)
        .map(|(&chunk, _)| chunk)
        .collect();
    // The final order does not depend on this one (the queue orders totally); sorting keeps
    // the walk itself reproducible.
    due.sort_unstable_by_key(|chunk| chunk.pack());

    let mut queue: BinaryHeap<Reverse<Head>> = BinaryHeap::new();
    for chunk in due {
        let head = world
            .ticks(origin(chunk))
            .and_then(|ticks| list(ticks, kind).peek())
            .map(|tick| Head::of(tick, chunk));
        let ticking = head.is_some_and(|h| h.trigger <= now) && world.is_block_ticking(chunk);
        let runner = runner(world.context(), kind);
        match head {
            None => {
                runner.next_trigger.remove(&chunk);
            }
            Some(head) if head.trigger > now => {
                runner.next_trigger.insert(chunk, head.trigger);
            }
            Some(head) => {
                if ticking {
                    runner.next_trigger.remove(&chunk);
                    queue.push(Reverse(head));
                }
            }
        }
    }

    let mut collected: Vec<ScheduledTick> = Vec::new();
    let mut reindex: Vec<(ChunkPos, i64)> = Vec::new();
    while collected.len() < cap {
        let Some(Reverse(top)) = queue.pop() else {
            break;
        };
        let next_best = queue.peek().map(|Reverse(head)| head.order());
        let Some(ticks) = world.ticks_mut(origin(top.chunk)) else {
            continue;
        };
        let container = list_mut(ticks, kind);
        let Some(first) = container.poll() else {
            continue;
        };
        collected.push(first);
        while collected.len() < cap {
            let Some(head) = container.peek() else {
                break;
            };
            let worse = next_best.is_some_and(|next| Head::of(head, top.chunk).order() > next);
            if head.trigger_tick > now || worse {
                break;
            }
            let Some(tick) = container.poll() else {
                break;
            };
            collected.push(tick);
        }
        match container.peek() {
            Some(head) if head.trigger_tick <= now && collected.len() < cap => {
                queue.push(Reverse(Head::of(head, top.chunk)));
            }
            Some(head) => reindex.push((top.chunk, head.trigger_tick)),
            None => {}
        }
    }
    reindex.extend(
        queue
            .into_iter()
            .map(|Reverse(head)| (head.chunk, head.trigger)),
    );

    let runner = runner(world.context(), kind);
    runner.next_trigger.extend(reindex);
    runner.to_run.extend(collected);
    runner.will_tick = OnceLock::new();
}

/// Step 4 for one tick: `ServerLevel.tickBlock` / `tickFluid`.
fn dispatch(world: &mut dyn BlockWorld, kind: TickKind, tick: &ScheduledTick) {
    let state = world.state(tick.pos);
    let behaviour = world.behaviour();
    match kind {
        TickKind::Block => {
            if block_id(state) == tick.kind {
                behaviour.tick(world, state, tick.pos);
            }
        }
        TickKind::Fluid => {
            let fluid_state = fluids::state::fluid_state(state);
            let fluid = fluids::state::fluid_type(state);
            let subtype_matches = plank_data::game_data::current()
                != plank_data::GameVersion::V26_3
                || tick.flowing == (!fluid_state.is_empty() && !fluid_state.is_source());
            // `minecraft:empty`'s tick does nothing in vanilla.
            if fluid == tick.kind && fluid != fluids::EMPTY && subtype_matches {
                behaviour.fluid_tick(world, tick.pos, state, fluid);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use plank_data::blocks::default_state;
    use plank_world::SavedTick;

    use super::*;
    use crate::world::memory::MemoryWorld;
    use crate::world::memory::script::{Call, Scripted};
    use crate::world::ticks::{
        TickPriority, has_scheduled_tick, schedule_tick, schedule_tick_inner, will_tick_this_tick,
    };

    fn state(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn id(name: &str) -> u32 {
        block_id(state(name))
    }

    fn at(x: i32, z: i32) -> BlockPos {
        BlockPos::new(x, 64, z)
    }

    /// Writes the block `name` at `pos` (no side effects) and schedules its block tick.
    fn schedule(
        world: &mut dyn BlockWorld,
        pos: BlockPos,
        name: &str,
        delay: i32,
        priority: TickPriority,
    ) -> bool {
        if world.state(pos) != state(name) {
            world.write_state(pos, state(name));
        }
        schedule_tick(world, TickKind::Block, pos, id(name), delay, priority)
    }

    /// The positions of the scheduled (block and fluid) ticks that ran, in order.
    fn ran(calls: Vec<Call>) -> Vec<BlockPos> {
        calls
            .into_iter()
            .filter_map(|call| match call {
                Call::Tick(pos) | Call::FluidTick(pos, _) => Some(pos),
                _ => None,
            })
            .collect()
    }

    /// What each tick saw: `[will a, will b, will c, has b, has d]`.
    type Seen = Vec<(BlockPos, [bool; 5])>;

    fn silent() -> (MemoryWorld, &'static Scripted) {
        let scripted = Scripted::leak(|_, _| false);
        (MemoryWorld::with_behaviour(scripted), scripted)
    }

    #[test]
    fn priority_beats_subtick_across_chunks() {
        let (mut world, scripted) = silent();
        world.set_game_time(10);
        let (a_stone, a_gravel) = (at(0, 0), at(1, 0));
        let (b_sand, b_dirt) = (at(16, 0), at(17, 0));
        schedule(&mut world, b_sand, "sand", 1, TickPriority::Normal); // sub-tick 0
        schedule(&mut world, a_stone, "stone", 1, TickPriority::Normal); // 1
        schedule(&mut world, a_gravel, "gravel", 1, TickPriority::High); // 2
        schedule(&mut world, b_dirt, "dirt", 1, TickPriority::ExtremelyHigh); // 3
        world.step(1);
        assert_eq!(ran(scripted.take()), [b_dirt, a_gravel, b_sand, a_stone]);
    }

    #[test]
    fn trigger_beats_priority_within_chunk() {
        let (mut world, scripted) = silent();
        world.set_game_time(10);
        let (a_stone, a_gravel, b_dirt) = (at(0, 0), at(1, 0), at(16, 0));
        schedule(&mut world, a_stone, "stone", 1, TickPriority::Normal);
        // Chunk A does not tick for one step: its tick goes overdue.
        world.set_ticking(a_stone.chunk(), false);
        world.step(1);
        assert!(ran(scripted.take()).is_empty());
        world.set_ticking(a_stone.chunk(), true);
        schedule(&mut world, a_gravel, "gravel", 1, TickPriority::High);
        schedule(&mut world, b_dirt, "dirt", 1, TickPriority::High);
        world.step(1);
        // In A the overdue normal tick runs before the due high one (trigger first); across
        // chunks the high one of B runs before both (priority, sub-tick).
        assert_eq!(ran(scripted.take()), [b_dirt, a_stone, a_gravel]);
    }

    #[test]
    fn cap_spills_to_next_tick() {
        let (mut world, scripted) = silent();
        world.context().block_ticks.set_cap(3);
        let a = [at(0, 0), at(1, 0), at(2, 0)];
        let b = [at(16, 0), at(17, 0)];
        let order = [a[0], b[0], a[1], b[1], a[2]];
        for pos in order {
            schedule(&mut world, pos, "stone", 1, TickPriority::Normal);
        }
        world.step(1);
        assert_eq!(ran(scripted.take()), &order[..3]);
        // The leftovers stay scheduled and indexed with their overdue trigger.
        let stone = id("stone");
        assert!(has_scheduled_tick(&world, TickKind::Block, b[1], stone));
        assert!(has_scheduled_tick(&world, TickKind::Block, a[2], stone));
        let runner = &world.context_ref().block_ticks;
        assert_eq!(runner.next_trigger(a[0].chunk()), Some(1));
        assert_eq!(runner.next_trigger(b[0].chunk()), Some(1));
        world.step(1);
        assert_eq!(ran(scripted.take()), &order[3..]);
        let runner = &world.context_ref().block_ticks;
        assert_eq!(runner.next_trigger(a[0].chunk()), None);
        assert_eq!(runner.next_trigger(b[0].chunk()), None);
    }

    #[test]
    fn scheduled_during_run_waits() {
        let (p, q) = (at(0, 0), at(1, 0));
        let scripted = Scripted::leak(move |world, call| {
            if call == Call::Tick(p) && world.game_time() == 1 {
                // The running tick is no longer scheduled: it may schedule itself again.
                assert!(!has_scheduled_tick(world, TickKind::Block, p, id("stone")));
                assert!(schedule(world, q, "sand", 0, TickPriority::Normal));
                assert!(schedule(world, p, "stone", 0, TickPriority::Normal));
            }
            false
        });
        let mut world = MemoryWorld::with_behaviour(scripted);
        schedule(&mut world, p, "stone", 1, TickPriority::Normal);
        world.step(1);
        assert_eq!(ran(scripted.take()), [p]);
        // Delay 0 from the run: the next tick, overdue, in sub-tick order.
        world.step(1);
        assert_eq!(ran(scripted.take()), [q, p]);
        world.step(1);
        assert!(ran(scripted.take()).is_empty());
    }

    #[test]
    fn fluid_delay0_from_block_phase_same_tick() {
        let (p, w, s) = (at(0, 0), at(1, 0), at(2, 0));
        let scripted = Scripted::leak(move |world, call| {
            match call {
                Call::Tick(pos) if pos == p => {
                    schedule_tick(
                        world,
                        TickKind::Fluid,
                        w,
                        fluids::WATER,
                        0,
                        TickPriority::Normal,
                    );
                }
                Call::FluidTick(pos, _) if pos == w => {
                    schedule(world, s, "sand", 0, TickPriority::Normal);
                }
                _ => {}
            }
            false
        });
        let mut world = MemoryWorld::with_behaviour(scripted);
        world.put(w, state("water"));
        schedule(&mut world, p, "stone", 1, TickPriority::Normal);
        world.step(1);
        // The block phase's fluid tick runs in the same tick's fluid phase ...
        assert_eq!(
            scripted.take(),
            [Call::Tick(p), Call::FluidTick(w, fluids::WATER)]
        );
        // ... the fluid phase's block tick in the next tick.
        world.step(1);
        assert_eq!(scripted.take(), [Call::Tick(s)]);
    }

    #[test]
    fn will_tick_only_collected_not_run() {
        let [a, b, c, d] = [0, 1, 2, 3].map(|x| at(x, 0));
        let seen: Arc<Mutex<Seen>> = Arc::default();
        let log = Arc::clone(&seen);
        let scripted = Scripted::leak(move |world, call| {
            if let Call::Tick(pos) = call {
                let stone = id("stone");
                let will = |p| will_tick_this_tick(&*world, TickKind::Block, p, stone);
                let has = |p| has_scheduled_tick(&*world, TickKind::Block, p, stone);
                let row = [will(a), will(b), will(c), has(b), has(d)];
                log.lock().unwrap().push((pos, row));
            }
            false
        });
        let mut world = MemoryWorld::with_behaviour(scripted);
        for pos in [a, b, c] {
            schedule(&mut world, pos, "stone", 1, TickPriority::Normal);
        }
        schedule(&mut world, d, "stone", 2, TickPriority::Normal);
        world.step(1);
        // [will a, will b, will c, has b, has d]: collected ticks are no longer scheduled;
        // a tick stops "will tick" when it starts running.
        assert_eq!(
            *seen.lock().unwrap(),
            [
                (a, [false, true, true, false, true]),
                (b, [false, false, true, false, true]),
                (c, [false, false, false, false, true]),
            ]
        );
        assert_eq!(scripted.take().len(), 3);
        assert!(!will_tick_this_tick(
            &world,
            TickKind::Block,
            d,
            id("stone")
        ));
        assert_eq!(world.context_ref().block_ticks.collected(), 0);
    }

    #[test]
    fn type_mismatch_consumed() {
        let (mut world, scripted) = silent();
        let (p, w, air) = (at(0, 0), at(1, 0), at(2, 0));
        let (stone, sand) = (id("stone"), id("sand"));
        schedule(&mut world, p, "stone", 1, TickPriority::Normal);
        // The block changes before its tick: the stone tick stays, blocking another one.
        world.put(p, state("sand"));
        assert!(!schedule_tick(
            &mut world,
            TickKind::Block,
            p,
            stone,
            1,
            TickPriority::Normal
        ));
        assert!(schedule(&mut world, p, "sand", 1, TickPriority::Normal));
        // A water source holds `water` (26.4 has no `flowing_water` id); air holds `empty`.
        world.put(w, state("water"));
        schedule_tick(
            &mut world,
            TickKind::Fluid,
            w,
            fluids::WATER,
            1,
            TickPriority::Normal,
        );
        schedule_tick(
            &mut world,
            TickKind::Fluid,
            air,
            fluids::EMPTY,
            1,
            TickPriority::Normal,
        );
        world.step(1);
        // Only the matching ticks ran; the others were consumed.
        assert_eq!(
            scripted.take(),
            [Call::Tick(p), Call::FluidTick(w, fluids::WATER)]
        );
        assert!(!has_scheduled_tick(&world, TickKind::Block, p, stone));
        assert!(!has_scheduled_tick(&world, TickKind::Block, p, sand));
        assert!(!has_scheduled_tick(
            &world,
            TickKind::Fluid,
            w,
            fluids::FLOWING_WATER
        ));
        assert!(schedule_tick(
            &mut world,
            TickKind::Block,
            p,
            stone,
            1,
            TickPriority::Normal
        ));
    }

    #[test]
    fn a_flowing_water_tick_on_a_source_does_not_run() {
        let (mut world, scripted) = silent();
        let w = at(0, 0);
        world.put(w, state("water"));
        // A tick that says it is for flowing water, on a water source: consumed, not run.
        assert!(schedule_tick_inner(
            &mut world,
            TickKind::Fluid,
            w,
            fluids::WATER,
            1,
            TickPriority::Normal,
            true,
        ));
        world.step(1);
        assert!(ran(scripted.take()).is_empty());
        assert!(!has_scheduled_tick(
            &world,
            TickKind::Fluid,
            w,
            fluids::WATER
        ));
    }

    #[test]
    fn not_ticking_chunk_keeps_due() {
        let (mut world, scripted) = silent();
        let (a, b) = (at(0, 0), at(16, 0));
        schedule(&mut world, a, "stone", 1, TickPriority::Normal);
        schedule(&mut world, b, "stone", 1, TickPriority::Normal);
        world.set_ticking(a.chunk(), false);
        world.step(2);
        assert_eq!(ran(scripted.take()), [b]);
        assert!(has_scheduled_tick(&world, TickKind::Block, a, id("stone")));
        assert_eq!(
            world.context_ref().block_ticks.next_trigger(a.chunk()),
            Some(1)
        );
        world.set_ticking(a.chunk(), true);
        world.step(1);
        assert_eq!(ran(scripted.take()), [a]);
    }

    #[test]
    fn unpacked_tie_by_chunk_key() {
        let (mut world, scripted) = silent();
        world.set_game_time(100);
        // Packed keys: Z (1, 0) = 1 < Y (-1, 0) = 2^32 - 1 < X (0, 1) = 2^32.
        let x = [at(0, 16), at(1, 16), at(2, 16)];
        let y = [at(-16, 0), at(-15, 0)];
        let z = [at(16, 0), at(17, 0)];
        let saved = |pos| SavedTick {
            kind: id("stone"),
            pos,
            delay: 1,
            priority: 0,
            flowing: false,
        };
        for pair in [&x[..2], &y[..], &z[..]] {
            for &pos in pair {
                world.put(pos, state("stone"));
            }
            world.load_ticks(
                pair[0].chunk(),
                ScheduledTicks {
                    blocks: TickList::from_saved(pair.iter().map(|&p| saved(p)).collect()),
                    fluids: TickList::new(),
                },
            );
        }
        // Saved ticks are pending until the unpack: nothing indexed for Y.
        assert_eq!(
            world.context_ref().block_ticks.next_trigger(y[0].chunk()),
            None
        );
        // A tick scheduled since the load runs after the unpacked ones (sub-tick 0).
        schedule(&mut world, x[2], "stone", 1, TickPriority::Normal);
        for chunk in [x[0].chunk(), y[0].chunk(), z[0].chunk()] {
            world.unpack_ticks(chunk);
        }
        world.step(1);
        // Sub-ticks -2 of the three chunks by chunk key, then -1, then 0.
        assert_eq!(
            ran(scripted.take()),
            [z[0], y[0], x[0], z[1], y[1], x[1], x[2]]
        );
    }
}
