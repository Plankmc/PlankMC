//! Applying an attack (M10 design D37): the melee resolver's ordered effects
//! ([`plank_game::combat::attack::AttackEffect`]) run through the damage pipeline, the
//! knockback with the victim's single direct `set_entity_motion`, Paper's sound fan-out,
//! `animate`, particles, durability and exhaustion.
//!
//! W0 stub: nothing is applied. MR (W4) fills it.

#![allow(
    clippy::unused_self,
    reason = "M10 W0 stubs: the bodies MR fills use the state"
)]

use plank_game::combat::attack::AttackEffect;
use plank_ports::ConnectionId;

use super::super::ServerState;

impl ServerState {
    /// Applies the effects of `connection`'s attack, in order.
    #[allow(dead_code, reason = "M10 W0 seam: CI's attack handler calls it (W4)")]
    pub(in crate::game) fn apply_attack(
        &mut self,
        connection: ConnectionId,
        effects: Vec<AttackEffect>,
    ) {
        let _ = (connection, effects);
    }
}
