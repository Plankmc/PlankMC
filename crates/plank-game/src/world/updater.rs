//! Neighbour and shape updates, following the behaviour of the official
//! `CollectingNeighborUpdater` with Paper's `max-chained-neighbor-updates` cap (D8, BI §4.4).
//!
//! Every shape update (`neighborShapeChanged`) and neighbour update (`neighborChanged`,
//! `updateNeighborsAt`) goes through the updater:
//!
//! * The first update while nothing runs starts a *run*: it is pushed on a stack and the run
//!   executes until the stack is empty, before the call returns.
//! * Updates added while a run is going (by a `set_block` inside an update) are collected in
//!   the current *layer*. As soon as a step added something, the layer is pushed on the stack
//!   so that its first update ends on top, and the run continues with it.
//! * The top entry runs one step at a time. A shape update or single neighbour update is one
//!   step. A six-neighbour update (`updateNeighborsAt`, order W E D U N S, minus a skipped
//!   face) is one neighbour per step, so a cascade started by its first neighbour finishes
//!   before its second neighbour is updated.
//! * Every update offered during a run counts; past the cap the rest are dropped, and the
//!   first dropped one is reported once ([`WorldEvent::ChainedUpdatesCapped`]).
//!
//! The run executes through [`BlockWorld`], so the state the updater keeps between steps is
//! only its stack, the current layer and the count.
//!
//! # The debug listener (M9 design D30, spike S1)
//!
//! An [`UpdateListener`] sees every update as it starts: at the top of each outer iteration of
//! the run (after the layer was pushed), every position of the entry on top of the stack is
//! reported, the order oracle of vanilla's `minecraft:neighbor_updates` debug subscription:
//!
//! * a shape update reports the position being updated (not the changed neighbour), a single
//!   neighbour update its position;
//! * a six-neighbour update reports its targets in [`UPDATE_ORDER`] (W E D U N S), without the
//!   skipped face, and reports them all again, in full, each time it resumes after a nested
//!   layer ran (Paper does both, S1);
//! * updates dropped by the cap are never reported.
//!
//! The application turns the listener on for the ticks an operator is subscribed
//! ([`UpdateListener::Outbox`]: one [`WorldEvent::NeighborUpdate`] per position, in push order
//! with the other side effects); in-process order tests collect the positions instead
//! ([`UpdateListener::Collect`], read with [`NeighborUpdater::take_trace`]).

use plank_types::BlockPos;

use super::events::WorldEvent;
use super::flags::{DEFAULT_MAX_CHAINED_NEIGHBOR_UPDATES, UpdateFlags};
use super::{BlockWorld, Direction, UPDATE_ORDER, WorldContext, relative};
use crate::blocks::shape_update::{ShapeUpdate, execute_shape_update};

/// One queued update.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Update {
    /// `ShapeUpdate`: the block at `update.pos` reacts to its neighbour's new state.
    Shape {
        update: ShapeUpdate,
        flags: UpdateFlags,
        limit: i32,
    },
    /// `MultiNeighborUpdate`: the six neighbours of `source`, one per step.
    Multi {
        source: BlockPos,
        source_block: u32,
        skip: Option<Direction>,
        next: usize,
    },
    /// `SimpleNeighborUpdate`: one block, its state read when the update runs.
    Simple { pos: BlockPos, source_block: u32 },
    /// `FullNeighborUpdate`: one block with a given state.
    Full {
        state: u16,
        pos: BlockPos,
        source_block: u32,
        moved_by_piston: bool,
    },
}

impl Update {
    /// The positions the debug listener reports when this entry starts or resumes: the
    /// updated position, or every target of a six-neighbour update (W E D U N S, without the
    /// skipped face), whatever step it is at.
    fn report(&self, out: &mut impl FnMut(BlockPos)) {
        match self {
            Update::Shape { update, .. } => out(update.pos),
            Update::Simple { pos, .. } | Update::Full { pos, .. } => out(*pos),
            Update::Multi { source, skip, .. } => {
                for direction in UPDATE_ORDER {
                    if Some(direction) != *skip {
                        out(relative(*source, direction));
                    }
                }
            }
        }
    }

    /// Runs one step; `true` when the entry has more steps.
    fn run_next(&mut self, world: &mut dyn BlockWorld) -> bool {
        match self {
            Update::Shape {
                update,
                flags,
                limit,
            } => {
                execute_shape_update(world, update, *flags, *limit);
                false
            }
            Update::Multi {
                source,
                source_block,
                skip,
                next,
            } => {
                let direction = UPDATE_ORDER[*next];
                *next += 1;
                let pos = relative(*source, direction);
                let state = world.state(pos);
                world
                    .behaviour()
                    .neighbor_changed(world, state, pos, *source_block, false);
                if *next < UPDATE_ORDER.len() && Some(UPDATE_ORDER[*next]) == *skip {
                    *next += 1;
                }
                *next < UPDATE_ORDER.len()
            }
            Update::Simple { pos, source_block } => {
                let state = world.state(*pos);
                world
                    .behaviour()
                    .neighbor_changed(world, state, *pos, *source_block, false);
                false
            }
            Update::Full {
                state,
                pos,
                source_block,
                moved_by_piston,
            } => {
                world.behaviour().neighbor_changed(
                    world,
                    *state,
                    *pos,
                    *source_block,
                    *moved_by_piston,
                );
                false
            }
        }
    }
}

/// Where the debug listener's positions go (see the module documentation).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateListener {
    /// No listener: nothing is reported.
    #[default]
    Off,
    /// Each reported position is appended here, in order (in-process order tests; read with
    /// [`NeighborUpdater::take_trace`]).
    Collect(Vec<BlockPos>),
    /// Each reported position is pushed onto the outbox as a [`WorldEvent::NeighborUpdate`]
    /// (the application's `minecraft:neighbor_updates` subscription, D30).
    Outbox,
}

/// The collecting neighbour updater of one level.
#[derive(Debug, Clone)]
pub struct NeighborUpdater {
    max_chained: i32,
    stack: Vec<Update>,
    added: Vec<Update>,
    count: i64,
    listener: UpdateListener,
}

impl Default for NeighborUpdater {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_CHAINED_NEIGHBOR_UPDATES)
    }
}

impl NeighborUpdater {
    /// An idle updater dropping updates past `max_chained` per run (negative: no cap).
    pub fn new(max_chained: i32) -> Self {
        Self {
            max_chained,
            stack: Vec::new(),
            added: Vec::new(),
            count: 0,
            listener: UpdateListener::Off,
        }
    }

    /// The cap on updates per run.
    pub fn max_chained(&self) -> i32 {
        self.max_chained
    }

    /// Whether a run is going.
    pub fn is_running(&self) -> bool {
        self.count > 0
    }

    /// The debug listener.
    pub fn listener(&self) -> &UpdateListener {
        &self.listener
    }

    /// Replaces the debug listener (positions collected so far go with the old one).
    pub fn set_listener(&mut self, listener: UpdateListener) {
        self.listener = listener;
    }

    /// Whether a debug listener is on.
    pub fn is_listening(&self) -> bool {
        self.listener != UpdateListener::Off
    }

    /// Counts one more update of the run and queues it, or drops it past the cap. True for
    /// the first one dropped, the only one that is reported.
    fn admit(&mut self, update: Update) -> bool {
        // The updates offered to this run before this one.
        let earlier = self.count;
        self.count += 1;
        let cap = i64::from(self.max_chained);
        if cap >= 0 && earlier >= cap {
            return earlier == cap;
        }
        if earlier > 0 {
            self.added.push(update);
        } else {
            self.stack.push(update);
        }
        false
    }

    /// Takes the positions an [`UpdateListener::Collect`] listener gathered so far, in order;
    /// the listener keeps collecting. Empty for any other listener.
    pub fn take_trace(&mut self) -> Vec<BlockPos> {
        match &mut self.listener {
            UpdateListener::Collect(trace) => std::mem::take(trace),
            UpdateListener::Off | UpdateListener::Outbox => Vec::new(),
        }
    }
}

/// `shapeUpdate`: the block at `update.pos` gets a shape update from its neighbour.
pub fn shape_update(
    world: &mut dyn BlockWorld,
    update: ShapeUpdate,
    flags: UpdateFlags,
    limit: i32,
) {
    let pos = update.pos;
    add_and_run(
        world,
        pos,
        Update::Shape {
            update,
            flags,
            limit,
        },
    );
}

/// `neighborChanged(pos, block)`: one neighbour update, the state read when it runs.
pub fn neighbor_changed(world: &mut dyn BlockWorld, pos: BlockPos, source_block: u32) {
    add_and_run(world, pos, Update::Simple { pos, source_block });
}

/// `neighborChanged(state, pos, block, movedByPiston)`: one neighbour update with a given state.
pub fn neighbor_changed_with_state(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    add_and_run(
        world,
        pos,
        Update::Full {
            state,
            pos,
            source_block,
            moved_by_piston,
        },
    );
}

/// `updateNeighborsAtExceptFromFacing`: the six neighbours of `source` in [`UPDATE_ORDER`],
/// except the one in direction `skip`.
pub fn update_neighbors_at(
    world: &mut dyn BlockWorld,
    source: BlockPos,
    source_block: u32,
    skip: Option<Direction>,
) {
    let next = usize::from(Some(UPDATE_ORDER[0]) == skip);
    add_and_run(
        world,
        source,
        Update::Multi {
            source,
            source_block,
            skip,
            next,
        },
    );
}

fn add_and_run(world: &mut dyn BlockWorld, origin: BlockPos, update: Update) {
    let updater = &mut world.context().updater;
    // Asked before the update is counted.
    let nested = updater.is_running();
    if updater.admit(update) {
        world
            .context()
            .events
            .push(WorldEvent::ChainedUpdatesCapped { pos: origin });
    }
    // The run already going picks the update up.
    if nested {
        return;
    }
    run_updates(world);
}

fn run_updates(world: &mut dyn BlockWorld) {
    loop {
        let updater = &mut world.context().updater;
        if updater.stack.is_empty() && updater.added.is_empty() {
            break;
        }
        // The layer goes on the stack so that its first update ends on top.
        while let Some(update) = updater.added.pop() {
            updater.stack.push(update);
        }
        // The entry about to start or resume is reported (D30).
        report_top(world.context());
        // The top entry is moved out while it runs: updates it adds go to the layer.
        while let Some(mut top) = world.context().updater.stack.pop() {
            let more = top.run_next(world);
            if !more {
                break;
            }
            let updater = &mut world.context().updater;
            updater.stack.push(top);
            if !updater.added.is_empty() {
                break;
            }
        }
    }
    let updater = &mut world.context().updater;
    updater.stack.clear();
    updater.added.clear();
    updater.count = 0;
}

/// Hands the positions of the entry on top of the stack to the debug listener.
fn report_top(context: &mut WorldContext) {
    let WorldContext {
        updater, events, ..
    } = context;
    let Some(top) = updater.stack.last() else {
        return;
    };
    match &mut updater.listener {
        UpdateListener::Off => {}
        UpdateListener::Collect(trace) => top.report(&mut |pos| trace.push(pos)),
        UpdateListener::Outbox => {
            top.report(&mut |pos| events.push(WorldEvent::NeighborUpdate { pos }));
        }
    }
}

#[cfg(test)]
mod tests;
