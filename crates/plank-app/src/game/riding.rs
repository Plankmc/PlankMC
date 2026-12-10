//! The riding packet rules of the game (M11d SK-R): the player-input packet's movement
//! keys become the player's [`RideInput`], which a ridden mob reads on its travel.
//!
//! The set-passengers packet, the move-vehicle correction, the sneak dismount and the jump
//! bar are later slices; the vehicle-side passenger diff already exists in the generic
//! tracker.

use plank_game::entity::riding::RideInput;
use plank_protocol::packets::play::input_flags;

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
