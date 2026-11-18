//! Neighbour and shape updates: a port of the behaviour of vanilla's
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

use plank_types::BlockPos;

use super::events::WorldEvent;
use super::flags::{DEFAULT_MAX_CHAINED_NEIGHBOR_UPDATES, UpdateFlags};
use super::{BlockWorld, Direction, UPDATE_ORDER, relative};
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

/// The collecting neighbour updater of one level.
#[derive(Debug, Clone)]
pub struct NeighborUpdater {
    max_chained: i32,
    stack: Vec<Update>,
    added: Vec<Update>,
    count: i64,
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

fn add_and_run(world: &mut dyn BlockWorld, pos: BlockPos, update: Update) {
    let updater = &mut world.context().updater;
    let running = updater.count > 0;
    let max = i64::from(updater.max_chained);
    let too_many = max >= 0 && updater.count >= max;
    updater.count += 1;
    if !too_many {
        if running {
            updater.added.push(update);
        } else {
            updater.stack.push(update);
        }
    } else if updater.count - 1 == max {
        world
            .context()
            .events
            .push(WorldEvent::ChainedUpdatesCapped { pos });
    }
    if !running {
        run_updates(world);
    }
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

#[cfg(test)]
mod tests;
