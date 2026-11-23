//! Item use in the game loop (M10 design D29, D30): starting a use from `use_item`, the
//! per-tick update in the living tick, completion, `player_action` `RELEASE_USE_ITEM`, the item
//! cooldown packets.
//!
//! W0 stub: releasing does nothing (as before M10). FO (W3) fills it.

#![allow(
    clippy::unused_self,
    reason = "M10 W0 stubs: the bodies FO fills use the state"
)]

use plank_ports::ConnectionId;

use super::super::ServerState;

impl ServerState {
    /// `player_action` `RELEASE_USE_ITEM` (status 5): `releaseUsingItem`.
    pub(in crate::game) fn release_using_item(&mut self, connection: ConnectionId) {
        let _ = connection;
    }
}
