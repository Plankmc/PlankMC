//! Rails (M9b design D32; package RD): placement (`north_south` or `east_west` from the
//! placer's facing, waterlogged in a water source), survival on a rigid top, shape solving
//! with Paper's rail fix ([`state`]), powered and activator rail propagation ([`powered`]),
//! neighbour changes and removal updates.
//!
//! * **Placing** (`onPlace`, when the block changed): the rail solves its shape and writes it
//!   ([`state::update_dir`] with `first`), its neighbours connect back; a straight rail
//!   (powered, activator) then runs its own neighbour step, one updater entry at its position
//!   ([`updater::neighbor_changed_with_state`]) with the state the world holds then (Paper).
//! * **Neighbour changed** (the block still there): a rail without a rigid top below, or a
//!   slope whose high side lost its rigid top, drops and is removed; otherwise the plain rail
//!   re-solves when the block that changed is a signal source and it has exactly three
//!   potential connections (the T switch), and powered and activator rails recompute
//!   `powered` ([`powered::update_state`]).
//! * **Removal and rewrites** (not by a piston): an old slope updates the neighbours above it,
//!   an old straight rail its own neighbours and those below. `set_block` runs this for every
//!   write of a rail state, also over the same block ([`crate::blocks::is_rail`]), so a rail
//!   rewritten by its own solve sends its old state's removal updates first (S8 rule 1).
//! * Waterlogged rails schedule their water tick on every shape update (the families'
//!   `update_shape` does it for every waterlogged state).
//!
//! Detector rails are rails like the others since M11d MC: they place, survive and reshape
//! as a straight rail, and their own redstone (powered while a minecart stands over them) is
//! [`detector`]'s.

pub mod detector;
pub mod powered;
pub mod state;

use plank_types::BlockPos;

use crate::blocks::ShapeUpdate;
use crate::blocks::families::state::same_block;
use crate::blocks::reactor::{RailKind, Reactor, reactor};
use crate::blocks::support::can_support_rigid_block;
use crate::interaction::place_context::PlaceContext;
use crate::world::events::WorldEvent;
use crate::world::{BlockWorld, Direction, block_id, relative, remove_block, updater};
use state::{RailShape, RailState, is_straight, shape, with_shape};

/// `getStateForPlacement` (`state` is the default state, waterlogged in a water source): an
/// east-west rail when the placer faces east or west, else north-south.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let _ = world;
    let east_west = matches!(
        context.horizontal_direction(),
        Direction::East | Direction::West
    );
    let shape = if east_west {
        RailShape::EastWest
    } else {
        RailShape::NorthSouth
    };
    Some(with_shape(state, shape))
}

/// `canSurvive`: a rigid top below.
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let _ = state;
    can_support_rigid_block(world, relative(pos, Direction::Down))
}

/// `updateShape`: the state is kept (the water tick of a waterlogged rail is scheduled by the
/// families' `update_shape` before it gets here; survival is checked on neighbour changes).
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let _ = world;
    update.state
}

/// `onPlace`: when the block changed, the rail solves its shape and, if straight, runs its own
/// neighbour step ([`update_state_on_place`]).
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    if !same_block(old_state, state) {
        update_state_on_place(world, state, pos, moved_by_piston);
    }
}

/// `BaseRailBlock.updateState(state, level, pos, movedByPiston)` with Paper's fix: the solve
/// ([`state::update_dir`] with `first`), then, for a straight rail, its own neighbour step as
/// one updater entry at `pos` carrying the state the world holds after the solve. Returns the
/// state the world holds at the end.
pub fn update_state_on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    moved_by_piston: bool,
) -> u16 {
    let solved = state::update_dir(world, pos, state, true);
    if !is_straight(state) {
        return solved;
    }
    updater::neighbor_changed_with_state(world, solved, pos, block_id(state), moved_by_piston);
    world.state(pos)
}

/// `neighborChanged`: while the block at `pos` is still the rail's, a rail that should be
/// removed ([`should_be_removed`]) drops and is removed (`removeBlock`, flags 3); otherwise the
/// class step: the plain rail's T switch, or powered and activator rails' power.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    if !same_block(world.state(pos), state) {
        return;
    }
    if should_be_removed(world.as_dyn(), pos, shape(state)) {
        world.context().events.push(WorldEvent::DropResources {
            pos,
            state,
            block_entity: None,
            breaker: None,
        });
        remove_block(world, pos, moved_by_piston);
        return;
    }
    match reactor(state) {
        Reactor::Rail(RailKind::Plain) => t_switch(world, state, pos, source_block),
        Reactor::Rail(RailKind::Powered | RailKind::Activator) => {
            powered::update_state(world, state, pos);
        }
        _ => {}
    }
}

/// `shouldBeRemoved`: no rigid top below, or a slope whose high side has no rigid top.
pub fn should_be_removed(world: &dyn BlockWorld, pos: BlockPos, shape: RailShape) -> bool {
    if !can_support_rigid_block(world, relative(pos, Direction::Down)) {
        return true;
    }
    shape
        .high_side()
        .is_some_and(|side| !can_support_rigid_block(world, relative(pos, side)))
}

/// `RailBlock.updateState(state, level, pos, block)`: the plain rail re-solves (not `first`:
/// it writes only a new shape) when the default state of the block that changed is a signal
/// source and the rail has exactly three potential connections.
fn t_switch(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, source_block: u32) {
    let source_is_signal = usize::try_from(source_block)
        .ok()
        .and_then(|index| plank_data::blocks::BLOCKS.get(index))
        .is_some_and(|block| world.behaviour().is_signal_source(block.default_state));
    if source_is_signal
        && RailState::new(pos, state).count_potential_connections(world.as_dyn()) == 3
    {
        state::update_dir(world, pos, state, false);
    }
}

/// `affectNeighborsAfterRemoval` (not by a piston): an old slope updates the neighbours above
/// it; an old straight rail (powered, activator, detector) its own neighbours, then those
/// below. `set_block` calls it for every write of a rail state, also over the same block.
pub fn affect_neighbors_after_removal(
    world: &mut dyn BlockWorld,
    removed_state: u16,
    cell: BlockPos,
    piston_moved: bool,
) {
    if piston_moved {
        return;
    }
    let removed_block = block_id(removed_state);
    // A slope leaves the cell above to re-read its support; a straight rail leaves
    // its own cell, then the cell below.
    if shape(removed_state).is_slope() {
        updater::update_neighbors_at(world, relative(cell, Direction::Up), removed_block, None);
    }
    if is_straight(removed_state) {
        updater::update_neighbors_at(world, cell, removed_block, None);
        updater::update_neighbors_at(world, relative(cell, Direction::Down), removed_block, None);
    }
}

#[cfg(test)]
mod tests;
