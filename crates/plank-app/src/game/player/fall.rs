//! Fall distance and fall damage from move packets (M10 design D25): `doCheckFallDamage` with
//! the client's delta and ground flag, the supporting block's `fall_on`, the resets, and
//! `causeFallDamage` with `safe_fall_distance` and `fall_damage_multiplier`; the accepted
//! moves' segments for the contact pass.
//!
//! W0 stub: falls do nothing. PL (W2) fills it and calls it from the move handler
//! (`player/movement.rs`).

#![allow(
    clippy::unused_self,
    reason = "M10 W0 stubs: the bodies PL fills use the state"
)]

use plank_ports::ConnectionId;

use super::super::ServerState;

impl ServerState {
    /// `doCheckFallDamage` for `connection`'s accepted move by `delta_y` with `on_ground`.
    #[allow(
        dead_code,
        reason = "M10 W0 seam: PL (W2) calls it from the move handler"
    )]
    pub(in crate::game) fn check_fall_damage(
        &mut self,
        connection: ConnectionId,
        delta_y: f64,
        on_ground: bool,
    ) {
        let _ = (connection, delta_y, on_ground);
    }
}
