//! Primed TNT and explosions in the game loop (M10 design D18–D20): the TNT's tracker view
//! (fuse and block state) and the `explode` packet to every player within 64 blocks after the
//! explosion's work.
//!
//! W0 stub: no view, no packet. TN (W3) fills it.

#![allow(
    clippy::unused_self,
    reason = "M10 W0 stubs: the bodies TN fills use the state"
)]

use plank_game::entity::Entity;
use plank_game::world::explosion::ExplosionOutcome;

use super::super::ServerState;
use super::super::tracking::EntityView;

/// The tracker view of a primed TNT.
pub(super) fn tnt_view(entity: &Entity) -> Option<EntityView> {
    let _ = entity;
    None
}

impl ServerState {
    /// The packet work of an explosion (D20): `explode` per player within 64 blocks.
    pub(super) fn send_explosion(&mut self, outcome: &ExplosionOutcome) {
        let _ = outcome;
    }
}
