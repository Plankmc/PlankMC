//! Elytra gliding's server state (M10b design B31): `player_command` `START_FALL_FLYING` (action
//! 6) runs `tryToStartFallFlying` (not on ground, not already gliding, not in water, no
//! levitation, a glider equipped: shared flag bit 7, else stop); the living tick's
//! `updateFallFlying` clears the flag when gliding is impossible and wears one glider every 20
//! gliding ticks (the `elytra_glide` game event every 10).
//!
//! **Stubs (W1a):** [`ServerState::start_fall_flying`] and [`ServerState::update_fall_flying`]
//! do nothing. PH (W2) fills them.

use plank_ports::ConnectionId;

use super::super::ServerState;

impl ServerState {
    /// `player_command` `START_FALL_FLYING` from `connection` (B31).
    ///
    /// Stub (W1a): nothing; PH fills it.
    pub(in crate::game) fn start_fall_flying(&mut self, connection: ConnectionId) {
        let _ = (connection, &self.players);
    }

    /// `updateFallFlying` after `connection`'s living tick (B31): the flag cleared when gliding
    /// is impossible (on ground, a passenger, levitation, no glider), one glider worn every 20
    /// gliding ticks (the `elytra_glide` game event every 10).
    ///
    /// Stub (W1a): nothing; PH fills it.
    pub(in crate::game) fn update_fall_flying(&mut self, connection: ConnectionId) {
        let _ = (connection, &self.players);
    }
}
