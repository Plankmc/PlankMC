//! Respawn (M10 design D32): `client_command` `PERFORM_RESPAWN` (refused while alive), the
//! respawn position, the player rebuilt with the same id (`restoreFrom`), the packet sequence
//! of S9, `immediate_respawn`.
//!
//! W0 stub: nothing happens. DR (W3) fills it; the lead adds the `client_command` dispatch
//! arm with W0-P's packet.

#![allow(
    clippy::unused_self,
    reason = "M10 W0 stubs: the bodies DR fills use the state"
)]

use plank_ports::ConnectionId;

use super::super::ServerState;

impl ServerState {
    /// `client_command` `PERFORM_RESPAWN` from `connection`.
    pub(in crate::game) fn respawn_player(&mut self, connection: ConnectionId) {
        let _ = connection;
    }
}
