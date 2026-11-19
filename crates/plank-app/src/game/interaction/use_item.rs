//! `use_item`: Paper's `handleUseItem` (an item used without a block target).
//!
//! The limiter, the loaded check and the acknowledgement work as for `use_item_on`. The
//! player's rotation is taken from the packet for the use (vanilla snaps the player to it).
//! In M7 only items placed on the water the player looks at (lily pads, frogspawn) change
//! blocks (without a place sound, as in Paper); everything else passes. A successful use
//! swings the arm for the players tracking the user (vanilla's `handleUseItem`), and for the
//! user too when the server swings; no block is resent.

use plank_game::interaction::place_context::Hand;
use plank_game::interaction::rules::DEFAULT_BLOCK_INTERACTION_RANGE;
use plank_game::interaction::use_on;
use plank_ports::ConnectionId;
use plank_protocol::packets::play::UseItem;
use plank_protocol::packets::play::block::InteractionHand;

use super::super::ServerState;

impl ServerState {
    /// Paper's `handleUseItem`; see the module documentation.
    pub(in crate::game) fn handle_use_item(&mut self, connection: ConnectionId, packet: &UseItem) {
        if !self.admit_use_packet(connection, packet.sequence.0) {
            return;
        }
        let hand = match packet.hand {
            InteractionHand::MainHand => Hand::Main,
            InteractionHand::OffHand => Hand::Off,
        };
        let (yaw, pitch) = if packet.yaw.is_finite() && packet.pitch.is_finite() {
            (packet.yaw, packet.pitch.clamp(-90.0, 90.0))
        } else {
            let Some(player) = self.players.get(&connection) else {
                return;
            };
            (player.yaw(), player.pitch())
        };
        let Some(placer) = self.placer_of(connection, yaw, pitch) else {
            return;
        };
        let before = self.hand_stack(connection, hand);
        if before.is_empty() {
            return;
        }
        let mut stack = before.clone();
        // An item used without a block target never reaches a block's menu.
        let (outcome, _) = self.run_use(connection, &placer, |world, context| {
            use_on::use_item(
                world,
                context,
                hand,
                &mut stack,
                DEFAULT_BLOCK_INTERACTION_RANGE,
            )
        });
        if stack != before {
            self.store_hand_stack(connection, hand, stack);
        }
        self.send_use_replies(connection, &outcome);
        self.flush_world_events();
        // `success.shouldSwing()`: a predicted swing goes to the trackers only.
        self.swing(connection, hand, outcome.result.swing());
    }
}
