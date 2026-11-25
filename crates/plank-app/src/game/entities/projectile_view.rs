//! The trackers' view of projectiles and area effect clouds (M10b design B5, B16): the
//! `add_entity` data (the owner's entity id, 0 without one), the arrows' position-and-rotation
//! rule, the hurting projectiles' `projectile_power` bundles, the item projectiles' stack in the
//! bundle and again at the first update, the crossbow arrows' flags and pierce level, the
//! crossbow fireworks' shot-at-angle data, and the clouds' radius, waiting and particle.
//!
//! The outbox's `sound_entity` (118, the trident's throw and Riptide) and `game_event` to one
//! player (6, an arrow that hit another player, to its owner) are sent here too
//! ([`ServerState::send_projectile_event`]).
//!
//! **Stubs (W1a):** [`view`] has no view of its own (`None`: the generic view is used),
//! [`spawn_data`] is 0 and [`ServerState::send_projectile_event`] sends nothing. PX (W1b) fills
//! them (with `tracking/generic.rs`).

use plank_game::entity::Entity;
use plank_game::entity::events::EntityEvent;

use super::super::ServerState;
use super::super::tracking::EntityView;

/// The tracker view of a projectile or a cloud, `None` to use the generic view.
///
/// Stub (W1a): `None`; PX fills it.
pub(super) fn view(entity: &Entity) -> Option<EntityView> {
    let _ = entity;
    None
}

/// The `add_entity` data of a projectile (the owner's entity id, 0 without one) or a cloud
/// (0).
///
/// Stub (W1a): 0; PX fills it.
pub(super) fn spawn_data(entity: &Entity) -> i32 {
    let _ = entity;
    0
}

impl ServerState {
    /// The packets of [`EntityEvent::SoundEntity`] (to the entity's viewers, and the player
    /// itself unless excepted) and [`EntityEvent::GameEventTo`] (to that player only).
    ///
    /// Stub (W1a): nothing; PX fills it.
    pub(super) fn send_projectile_event(&mut self, event: &EntityEvent) {
        let _ = (event, &self.players);
    }
}
