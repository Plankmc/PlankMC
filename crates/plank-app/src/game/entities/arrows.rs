//! The players' touch of arrows and tridents (M10b design B17): in the player living tick's
//! touch (step 6b″, after items and orbs), every arrow in ground (or a no-physics trident)
//! touching the player goes through `plank_game::entity::projectile::arrow::player_touch`; a
//! pickup sends `take_item_entity` (count 1) to the arrow's viewers, then its
//! `remove_entities`.
//!
//! **Stub (W1a):** [`ServerState::touch_projectiles`] picks nothing up. PA (W2) fills it.

use plank_ports::ConnectionId;

use super::super::ServerState;

impl ServerState {
    /// The player `connection` touches the arrows and tridents around it (B17).
    ///
    /// Stub (W1a): nothing; PA fills it.
    pub(crate) fn touch_projectiles(&mut self, connection: ConnectionId) {
        let _ = (connection, &self.players);
    }
}
