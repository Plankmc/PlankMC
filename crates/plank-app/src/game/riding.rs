//! The riding packet rules of the game (M11d SK-R): the player-input packet's movement
//! keys become the player's [`RideInput`], which a ridden mob reads on its travel.
//!
//! The set-passengers packet, the move-vehicle correction, the sneak dismount and the jump
//! bar are later slices; the vehicle-side passenger diff already exists in the generic
//! tracker.

use plank_game::entity::riding::RideInput;
use plank_ports::ConnectionId;
use plank_protocol::packets::play::{self, input_flags};

use super::ServerState;
use super::player::Player;

/// The movement keys of a player-input packet's `flags` (vanilla's `Input` bits).
pub(crate) fn ride_input(flags: u8) -> RideInput {
    RideInput {
        forward: flags & input_flags::FORWARD != 0,
        backward: flags & input_flags::BACKWARD != 0,
        left: flags & input_flags::LEFT != 0,
        right: flags & input_flags::RIGHT != 0,
        jump: flags & input_flags::JUMP != 0,
        sneak: flags & input_flags::SHIFT != 0,
        sprint: flags & input_flags::SPRINT != 0,
    }
}

/// `handlePlayerInput`'s riding part: keep the client's held keys on the player.
pub(crate) fn on_player_input(player: &mut Player, flags: u8) {
    player.set_ride_input(ride_input(flags));
}

/// `handlePlayerCommand`'s riding-jump actions (`START_RIDING_JUMP`, `STOP_RIDING_JUMP`):
/// the charge goes to the player and the controlled mob's kind hooks run through the game's
/// [`plank_game::entity::riding::on_jump_command`] in an entity-phase port.
pub(crate) fn on_jump_command(
    state: &mut ServerState,
    connection: ConnectionId,
    start: bool,
    power: i32,
) {
    let Some(entity_id) = state.players.get(&connection).map(Player::entity_id) else {
        return;
    };
    let (mut world, mut players) = state.entity_phase_parts();
    plank_game::entity::riding::on_jump_command(&mut world, &mut players, entity_id, start, power);
}

/// `handleMoveVehicle`: the client moved the vehicle it controls (Paper's correction rules
/// live in the player's movement state).
pub(crate) fn on_move_vehicle(
    state: &mut ServerState,
    connection: ConnectionId,
    packet: &play::MoveVehicle,
) {
    let (mut world, players) = state.entity_phase_parts();
    let Some(player) = players.players.get_mut(&connection) else {
        return;
    };
    player.handle_move_vehicle(packet, &mut world);
}
