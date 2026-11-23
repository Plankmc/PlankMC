//! Player experience in the game loop (M10 design D15): the orb pickup of the player living
//! tick (one random orb per tick among those touched, `take_xp_delay` 2, Mending, then the
//! points), `set_experience` when the total changed, and the level-up sound.
//!
//! W0 stub: no orb exists. XP (W3) fills it.

#![allow(
    clippy::unused_self,
    reason = "M10 W0 stubs: the bodies XP fills use the state"
)]

use plank_ports::ConnectionId;

use super::super::ServerState;

impl ServerState {
    /// The touch of experience orbs in `connection`'s living tick (step 6b″).
    pub(in crate::game) fn touch_experience_orbs(&mut self, connection: ConnectionId) {
        let _ = connection;
    }
}
