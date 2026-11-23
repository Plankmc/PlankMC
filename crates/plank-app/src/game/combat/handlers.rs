//! Attack, interact and spectator packets (M10 design D35, D36, D38): validation in vanilla's
//! order with Paper's additions (immobile players, client loaded, spectators, Paper's self
//! kick, AFK reset, the target and the border, the ranges, the held item, the invalid-entity
//! kick, `minimum_attack_charge`), the interact's sneak flag, and the spectator camera.
//!
//! W0 stub: every handler does nothing. CI (W4) fills them; the lead adds the dispatch arms
//! for `attack`, `interact` and `spectator_action` with W0-P's packets.

#![allow(
    clippy::unused_self,
    reason = "M10 W0 stubs: the bodies CI fills use the state"
)]

use plank_ports::ConnectionId;
use plank_protocol::packets::play;
use plank_types::Vec3;

use super::super::ServerState;

/// Whether `packet` goes to [`ServerState::handle_combat_packet`].
pub(in crate::game) fn is_combat_packet(packet: &play::Serverbound) -> bool {
    use play::Serverbound as S;
    match packet {
        S::Attack(_) | S::Interact(_) | S::SpectatorAction(_) | S::ClientCommand(_) => true,
        S::PlayerAction(action) => matches!(
            action.action,
            play::PlayerActionKind::ReleaseUseItem | play::PlayerActionKind::Stab
        ),
        _ => false,
    }
}

impl ServerState {
    /// Routes the serverbound `attack`, `interact`, `spectator_action` and `client_command`
    /// packets and the `player_action` release and stab to their handlers (M10 W0 dispatch).
    pub(in crate::game) fn handle_combat_packet(
        &mut self,
        connection: ConnectionId,
        packet: &play::Serverbound,
    ) {
        use play::Serverbound as S;
        match packet {
            S::Attack(packet) => self.handle_attack(connection, packet.entity_id.0),
            S::Interact(packet) => self.handle_interact(
                connection,
                packet.entity_id.0,
                i32::from(packet.hand == play::InteractionHand::OffHand),
                packet.location.0,
                packet.using_secondary_action,
            ),
            S::SpectatorAction(packet) => self.handle_spectator_action(connection, packet.target.0),
            S::ClientCommand(packet)
                if packet.action == play::ClientCommandAction::PerformRespawn =>
            {
                self.respawn_player(connection);
            }
            S::PlayerAction(action) if action.action == play::PlayerActionKind::ReleaseUseItem => {
                self.release_using_item(connection);
            }
            S::PlayerAction(action) if action.action == play::PlayerActionKind::Stab => {
                self.handle_stab(connection);
            }
            _ => {}
        }
    }

    /// Serverbound `attack` (id 1): `connection` attacks the entity `target`.
    pub(in crate::game) fn handle_attack(&mut self, connection: ConnectionId, target: i32) {
        let _ = (connection, target);
    }

    /// Serverbound `interact` (id 26): `connection` interacts with `target` with `hand` (an
    /// `InteractionHand` id) at `location` (relative to the target), sneaking or not.
    pub(in crate::game) fn handle_interact(
        &mut self,
        connection: ConnectionId,
        target: i32,
        hand: i32,
        location: Vec3,
        sneaking: bool,
    ) {
        let _ = (connection, target, hand, location, sneaking);
    }

    /// Serverbound `spectator_action` (id 63): a spectator asks to watch the entity `target`
    /// (`None`: its own view).
    pub(in crate::game) fn handle_spectator_action(
        &mut self,
        connection: ConnectionId,
        target: Option<i32>,
    ) {
        let _ = (connection, target);
    }

    /// `player_action` STAB (status 8): decoded and ignored until M10b's spears.
    pub(in crate::game) fn handle_stab(&mut self, connection: ConnectionId) {
        tracing::trace!("connection {connection}: spear stab ignored until M10b");
    }
}
