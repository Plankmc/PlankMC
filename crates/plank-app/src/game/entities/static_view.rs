//! Static entities in the game loop (M10 design D41): the tracker view of item frames,
//! paintings, armor stands, minecarts, boats, end crystals and leash knots (their Spigot range
//! and update interval, `add_entity` data and the synched values derived from the saved keys).
//!
//! W0 stub: no view (static entities stay unsent). ST (W4) fills it.

use plank_game::entity::Entity;

use super::super::tracking::EntityView;

/// The tracker view of a static entity.
pub(super) fn view(entity: &Entity) -> Option<EntityView> {
    let _ = entity;
    None
}
