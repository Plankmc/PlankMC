//! `sign_update`: the text typed in the sign editor (D15, BI §6.2).
//!
//! Formatting codes are stripped from each line; the text replaces the edited side when the
//! sign is not waxed and the sender holds the editor right; the next chunk broadcast then
//! sends `block_update` and `block_entity_data` to every viewer. A refused update is logged
//! like vanilla and, like Paper, the sign's data is resent to the sender within 32 blocks so
//! the client's predicted text reverts.

use plank_game::blocks::sign::{
    SignUpdateRefusal, limit_sign_line, strip_formatting, update_sign_text,
};
use plank_ports::ConnectionId;
use plank_protocol::packets::play::{SignSide, SignUpdate};
use tracing::warn;

use super::super::ServerState;
use super::super::block_world::LevelBlocks;
use super::super::broadcast::block_entity_packet;

/// Paper resends a refused sign to players closer than this (blocks).
const REFUSED_RESEND_RANGE: f64 = 32.0;

impl ServerState {
    /// `handleSignUpdate`; see the module documentation.
    pub(in crate::game) fn handle_sign_update(
        &mut self,
        connection: ConnectionId,
        packet: &SignUpdate,
    ) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let uuid = player.uuid().as_u128();
        let name = player.name().to_owned();
        let feet = player.pos();
        let lines = packet
            .lines
            .clone()
            .map(|line| strip_formatting(limit_sign_line(&line)));
        let front = packet.side == SignSide::Front;
        let pos = packet.pos;
        let game_time = self.game_time();
        let result = {
            let mut world = LevelBlocks::new(
                &mut self.world.chunks,
                &mut self.block_changes,
                game_time,
                Vec::new(),
            );
            update_sign_text(
                &mut world,
                &mut self.interaction.signs,
                pos,
                uuid,
                front,
                &lines,
            )
        };
        if result != Err(SignUpdateRefusal::NotEditable) {
            return;
        }
        warn!("Player {name} just tried to change non-editable sign");
        let (dx, dy, dz) = (
            feet.x - f64::from(pos.x),
            feet.y - f64::from(pos.y),
            feet.z - f64::from(pos.z),
        );
        if dx * dx + dy * dy + dz * dz >= REFUSED_RESEND_RANGE * REFUSED_RESEND_RANGE {
            return;
        }
        let state = self.block_state_or_void(pos);
        let packet = self
            .world
            .chunks
            .get(pos.chunk())
            .and_then(|chunk| block_entity_packet(chunk, pos, state));
        if let (Some(packet), Some(player)) = (packet, self.players.get_mut(&connection)) {
            player.send(&packet);
        }
    }
}
