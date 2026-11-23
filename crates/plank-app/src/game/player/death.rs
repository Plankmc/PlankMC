//! Player death (M10 design D31): the totem first, then `ServerPlayer.die` in Paper's order
//! (drops, death sound, `entity_die`, the open container closed, `player_combat_kill`, the
//! death message, experience orbs, inventory cleared, entity event 3, `LastDeathLocation`).
//!
//! W0 stub: nobody dies. DR (W3) fills it.

#![allow(
    clippy::unused_self,
    reason = "M10 W0 stubs: the bodies DR fills use the state"
)]

use plank_game::living::damage::DamageSource;
use plank_ports::ConnectionId;

use super::super::ServerState;

impl ServerState {
    /// `ServerPlayer.die(source)` for `connection`.
    #[allow(
        dead_code,
        reason = "M10 W0 seam: LS and DR call it when the pipeline kills a player"
    )]
    pub(in crate::game) fn player_died(&mut self, connection: ConnectionId, source: &DamageSource) {
        let _ = (connection, source);
    }
}
