//! Command sources as Brigadier sees them, and the sources the game builds.
//!
//! Vanilla builds a fresh `CommandSourceStack` for every command (`parseCommand`), so an op
//! change applies to the next command without any cache; Plank does the same.

use plank_ports::ConnectionId;
use plank_types::Vec3;

use super::{CommandSource, PermissionSet, RconId};
use crate::game::{ServerState, chat};

impl plank_brigadier::Source for CommandSource {
    fn permission_level(&self) -> u8 {
        self.permissions.level()
    }
}

impl ServerState {
    /// The source of a command typed by a joined player (`ServerPlayer.createCommandSourceStack`):
    /// their position, rotation (pitch, yaw), level, op level and display name.
    pub(crate) fn player_source(&self, connection: ConnectionId) -> Option<CommandSource> {
        let player = self.players.get(&connection)?;
        let permissions = PermissionSet::level_based(self.op_level(player.uuid()));
        let mut display_name = chat::display_name(player.name(), player.uuid());
        if let Some(team) =
            crate::game::scoreboard::team_for_holder(&self.scoreboard.board, player.name())
        {
            display_name = crate::game::scoreboard::apply_team_format(
                &display_name,
                plank_types::TextComponent::text(player.name()),
                &team,
            );
        }
        Some(CommandSource::player(
            connection,
            player.name(),
            display_name,
            player.pos(),
            (player.pitch(), player.yaw()),
            player.level(),
            permissions,
        ))
    }

    /// The console source (`MinecraftServer.createCommandSourceStack`): in the world spawn's
    /// level, at the lower corner of the world spawn block.
    pub(crate) fn console_source(&self) -> CommandSource {
        CommandSource::console(self.spawn_level(), self.spawn_corner())
    }

    /// The source of an RCON request (`RconConsoleSource`): in the world spawn's level, at
    /// the lower corner of the spawn block.
    pub(crate) fn rcon_source(&self, id: RconId) -> CommandSource {
        CommandSource::rcon(id, self.spawn_level(), self.spawn_corner())
    }

    /// `Vec3.atLowerCornerOf(spawn)`.
    fn spawn_corner(&self) -> Vec3 {
        let spawn = self.world.level_state.spawn().pos;
        Vec3::new(f64::from(spawn.x), f64::from(spawn.y), f64::from(spawn.z))
    }
}
