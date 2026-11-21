//! The piston head (`PistonHeadBlock`, M9 design D32, RS §1.13.6).
//!
//! A head survives only in front of a *fitting base* (an extended piston of its type — normal
//! or sticky — and facing) or a moving piston of its facing; a shape update from behind
//! removes a head that cannot survive. Removing a head destroys a fitting base with its drops
//! (a retraction never does: the base is a moving piston by then). A neighbour update reaching
//! a surviving head is passed on to the block behind it. Paper's rule for non-sticky
//! retractions (the head goes only when it is exactly the default head of the facing) is the
//! base's ([`super::base`]). A creative player breaking a head destroys a fitting base first,
//! without drops ([`player_will_destroy`], called by digging).

use plank_types::BlockPos;

use super::{facing, is_base, is_moving, is_sticky_base};
use crate::blocks::families::state::{get, get_bool};
use crate::blocks::shape_update::ShapeUpdate;
use crate::world::flags::UPDATE_LIMIT;
use crate::world::{BlockWorld, destroy_block, relative, updater};

/// `isFittingBase`: `base` is an extended piston of the head's type and facing.
pub fn is_fitting_base(head: u16, base: u16) -> bool {
    let sticky = get(head, "type") == Some("sticky");
    is_base(base)
        && is_sticky_base(base) == sticky
        && get_bool(base, "extended")
        && facing(base) == facing(head)
}

/// The position behind a head (where its base stands).
fn base_pos(head: u16, pos: BlockPos) -> BlockPos {
    relative(pos, facing(head).opposite())
}

/// `updateShape` (piston heads): a change behind a head that cannot survive removes it.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let state = update.state;
    if update.direction.opposite() == facing(state)
        && !can_survive(world.as_dyn(), state, update.pos)
    {
        0
    } else {
        state
    }
}

/// `canSurvive` (piston heads): a fitting base behind, or a moving piston of the same facing.
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let behind = world.state(base_pos(state, pos));
    is_fitting_base(state, behind) || (is_moving(behind) && facing(behind) == facing(state))
}

/// `neighborChanged` (piston heads): a surviving head passes the update on to the block
/// behind it.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = moved_by_piston;
    if can_survive(world.as_dyn(), state, pos) {
        updater::neighbor_changed(world, base_pos(state, pos), source_block);
    }
}

/// `playerWillDestroy` (piston heads), for a player who prevents block drops (creative): a
/// fitting base behind the head is destroyed first, without drops. The head then goes with its
/// own shape update; digging's removal of it finds air.
pub fn player_will_destroy(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let base = base_pos(state, pos);
    if is_fitting_base(state, world.state(base)) {
        destroy_block(world, base, false, None, UPDATE_LIMIT);
    }
}

/// `affectNeighborsAfterRemoval` (piston heads): a fitting base behind the removed head is
/// destroyed with its drops.
pub fn affect_neighbors_after_removal(
    world: &mut dyn BlockWorld,
    old_state: u16,
    pos: BlockPos,
    moved_by_piston: bool,
) {
    let _ = moved_by_piston;
    let base = base_pos(old_state, pos);
    if is_fitting_base(old_state, world.state(base)) {
        destroy_block(world, base, true, None, UPDATE_LIMIT);
    }
}
