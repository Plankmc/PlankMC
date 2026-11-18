//! Shape updates (`updateShape`) in vanilla's direction order (BI §4.3).
//!
//! When a block changes (and `set_block` was not given [`UpdateFlags::KNOWN_SHAPE`]), each of
//! its six neighbours, in [`UPDATE_SHAPE_ORDER`] (W E N S D U), gets a shape update through the
//! neighbour updater: the neighbour's behaviour computes its new state from the changed block
//! ([`BlockBehaviour::update_shape`]). An unchanged state does nothing; air removes the block
//! with `destroy_block` (particles, drops unless [`UpdateFlags::SUPPRESS_DROPS`]); any other
//! state is set with the same flags minus `SUPPRESS_DROPS` and the same remaining limit. This
//! is how torches pop, door halves follow each other and fences connect.
//!
//! What each block family computes is W4-L's work (`families`); until a family overrides it,
//! [`BlockBehaviour::update_shape`] keeps the state.
//!
//! [`BlockBehaviour::update_shape`]: super::BlockBehaviour::update_shape

use plank_types::BlockPos;

use crate::world::flags::UpdateFlags;
use crate::world::updater::shape_update;
use crate::world::{BlockWorld, Direction, UPDATE_SHAPE_ORDER, relative, update_or_destroy};

/// One shape update: the block at `pos` (in `state` when the update runs) learns that its
/// neighbour in `direction`, at `neighbor_pos`, is now `neighbor_state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShapeUpdate {
    /// The block being updated.
    pub pos: BlockPos,
    /// Its state; filled in when the update runs (vanilla reads it then).
    pub state: u16,
    /// The direction from `pos` to the changed neighbour.
    pub direction: Direction,
    /// The changed neighbour.
    pub neighbor_pos: BlockPos,
    /// The neighbour's new state.
    pub neighbor_state: u16,
}

/// `updateNeighbourShapes`: queues a shape update for each neighbour of `pos` in
/// [`UPDATE_SHAPE_ORDER`], telling it that `pos` is now `state`.
pub fn update_neighbour_shapes(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    flags: UpdateFlags,
    limit: i32,
) {
    for direction in UPDATE_SHAPE_ORDER {
        let neighbor = relative(pos, direction);
        shape_update(
            world,
            ShapeUpdate {
                pos: neighbor,
                state: 0,
                direction: direction.opposite(),
                neighbor_pos: pos,
                neighbor_state: state,
            },
            flags,
            limit,
        );
    }
}

/// `NeighborUpdater.executeShapeUpdate`: reads the block's current state, asks its behaviour
/// for the new one and applies it (`Block.updateOrDestroy`). Redstone wire ignores the update
/// under [`UpdateFlags::SKIP_SHAPE_UPDATE_ON_WIRE`].
pub fn execute_shape_update(
    world: &mut dyn BlockWorld,
    update: &ShapeUpdate,
    flags: UpdateFlags,
    limit: i32,
) {
    let current = world.state(update.pos);
    if flags.contains(UpdateFlags::SKIP_SHAPE_UPDATE_ON_WIRE) && is_redstone_wire(current) {
        return;
    }
    let update = ShapeUpdate {
        state: current,
        ..*update
    };
    let new_state = world.behaviour().update_shape(world, &update);
    update_or_destroy(world, current, new_state, update.pos, flags, limit);
}

fn is_redstone_wire(state: u16) -> bool {
    plank_data::blocks::block_of_state(state).is_some_and(|b| b.name == "minecraft:redstone_wire")
}
