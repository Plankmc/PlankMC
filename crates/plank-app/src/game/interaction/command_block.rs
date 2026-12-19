//! `set_command_block` and `set_command_minecart`: the command editors' saves
//! (`handleSetCommandBlock` and `handleSetCommandMinecart`).
//!
//! A player who may use command blocks ([`can_use_command_blocks`]) edits the block
//! entity at the position (or the cart): the command, the track switch, and for a block
//! also the mode, the conditional and the automatic switches, with the block state
//! following. While command blocks work the block is sent again (`onUpdated`); the
//! answer is the success text, or the disabled text while they do not, and an empty
//! command is answered with nothing. Anyone else gets `advMode.notAllowed` and nothing
//! changes. Neither packet checks a distance: vanilla's handlers do not either.

use plank_game::blocks::command_block::{self, EditorEdit, Mode};
use plank_game::entity::vehicle::command_minecart;
use plank_game::interaction::rules::can_use_command_blocks;
use plank_game::world::BlockWorld as _;
use plank_ports::ConnectionId;
use plank_protocol::packets::play::{
    CommandBlockMode, SetCommandBlock, SetCommandMinecart, SystemChat,
};
use plank_types::TextComponent;

use super::super::ServerState;

/// `handleSetCommandBlock`; see the module documentation.
impl ServerState {
    pub(in crate::game) fn handle_set_command_block(
        &mut self,
        connection: ConnectionId,
        packet: &SetCommandBlock,
    ) {
        let allowed = self.players.get(&connection).is_some_and(|player| {
            can_use_command_blocks(player.game_mode(), self.op_level(player.uuid()))
        });
        if !allowed {
            self.send_editor_message(
                connection,
                TextComponent::translatable("advMode.notAllowed", vec![]),
            );
            return;
        }
        let enabled = self.game_rule_bool("command_blocks_work");
        let mode = match packet.mode {
            CommandBlockMode::Sequence => Mode::Sequence,
            CommandBlockMode::Auto => Mode::Auto,
            CommandBlockMode::Redstone => Mode::Redstone,
        };
        let edit = EditorEdit {
            command: packet.command.0.clone(),
            mode,
            track_output: packet.track_output,
            conditional: packet.conditional,
            automatic: packet.automatic,
        };
        let applied = {
            let mut world = self.level_blocks();
            let applied = command_block::apply_editor_edit(&mut world, packet.pos, &edit);
            if applied && enabled {
                // `BaseCommandBlock.onUpdated`: the block goes to its viewers again.
                world.block_changed(packet.pos);
            }
            applied
        };
        if applied && !packet.command.0.is_empty() {
            let key = if enabled {
                "advMode.setCommand.success"
            } else {
                "advMode.setCommand.disabled"
            };
            self.send_editor_message(
                connection,
                TextComponent::translatable(
                    key,
                    vec![TextComponent::text(packet.command.0.clone())],
                ),
            );
        }
    }

    /// `handleSetCommandMinecart`; see the module documentation.
    pub(in crate::game) fn handle_set_command_minecart(
        &mut self,
        connection: ConnectionId,
        packet: &SetCommandMinecart,
    ) {
        let allowed = self.players.get(&connection).is_some_and(|player| {
            can_use_command_blocks(player.game_mode(), self.op_level(player.uuid()))
        });
        if !allowed {
            self.send_editor_message(
                connection,
                TextComponent::translatable("advMode.notAllowed", vec![]),
            );
            return;
        }
        let enabled = self.game_rule_bool("command_blocks_work");
        let id = packet.entity.0;
        let applied = {
            let mut world = self.level_blocks();
            command_minecart::apply_editor_edit(
                &mut world,
                id,
                &packet.command.0,
                packet.track_output,
                enabled,
            )
        };
        if applied && !packet.command.0.is_empty() {
            let key = if enabled {
                "advMode.setCommand.success"
            } else {
                "advMode.setCommand.disabled"
            };
            self.send_editor_message(
                connection,
                TextComponent::translatable(
                    key,
                    vec![TextComponent::text(packet.command.0.clone())],
                ),
            );
        }
    }

    /// One editor answer as a system message to the player.
    fn send_editor_message(&mut self, connection: ConnectionId, content: TextComponent) {
        if let Some(player) = self.players.get_mut(&connection) {
            player.send(&SystemChat {
                content,
                overlay: false,
            });
        }
    }
}
