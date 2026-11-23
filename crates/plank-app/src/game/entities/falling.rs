//! Falling blocks in the game loop (M10 design D17): their tracker view (`add_entity` with the
//! block state id as data, the start position) and the landing's `add_transient_block`.
//!
//! W0 stub: no view. FB (W3) fills it.

use plank_game::entity::Entity;

use super::super::tracking::EntityView;

/// The tracker view of a falling block.
pub(super) fn view(entity: &Entity) -> Option<EntityView> {
    let _ = entity;
    None
}
