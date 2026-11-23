//! Experience orbs in the game loop (M10 design D15): their tracker view (`add_entity` and the
//! synched value) and the pickup's `take_item_entity`.
//!
//! W0 stub: no view. XP (W3) fills it.

use plank_game::entity::Entity;

use super::super::tracking::EntityView;

/// The tracker view of an orb.
pub(super) fn view(entity: &Entity) -> Option<EntityView> {
    let _ = entity;
    None
}
