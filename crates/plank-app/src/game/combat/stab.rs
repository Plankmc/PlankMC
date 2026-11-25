//! The spear's jab and the attack on a redirectable projectile in the game loop (M10b design
//! B45, B47, B48; X2 S12).
//!
//! * [`ServerState::perform_stab`] (`player_action` STAB): spectators ignored, the minimum
//!   attack charge, a `piercing_weapon` in the main hand, then the domain jab
//!   (`plank_game::combat::spear::stab`) and its effects: the hurts, `item.spear.hit`, the
//!   attack sound and the STAB swing to trackers only, Lunge.
//! * [`ServerState::redirect_projectile`] (`attack` on a fireball, small fireball or wind
//!   charge): `AIM_DEFLECT` along the attacker's look
//!   (`plank_game::entity::projectile::deflect::deflect_by_attack`), the attacker the new
//!   owner, `attack.nodamage` to the others, the attack counter reset.
//!
//! **Stubs (W1a):** both do nothing (M10's behaviour: a stab is ignored, and M10 had no
//! redirectable projectile in its store). SM (W2) fills them.

use plank_ports::ConnectionId;

use super::super::ServerState;

impl ServerState {
    /// `player_action` STAB (status 8) by `connection` (B45).
    ///
    /// Stub (W1a): ignored; SM fills it.
    pub(in crate::game) fn perform_stab(&mut self, connection: ConnectionId) {
        let _ = &self.players;
        tracing::trace!("connection {connection}: spear stab ignored until SM");
    }

    /// `connection` attacks the redirectable projectile `id` (B48).
    ///
    /// Stub (W1a): nothing; SM fills it.
    pub(in crate::game) fn redirect_projectile(&mut self, connection: ConnectionId, id: i32) {
        let _ = (connection, id, &self.players);
    }
}
