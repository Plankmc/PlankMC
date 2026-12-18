//! `/defaultgamemode <gamemode>` (level 2; vanilla `DefaultGameModeCommands`).
//!
//! Sets the level's default game mode (`setDefaultGameType`: what new players get and what
//! `level.dat` stores as `GameType`) and broadcasts `commands.defaultgamemode.success` with
//! the mode's `gameMode.<name>`. With `force-gamemode` on, the new default is also
//! enforced on every online player (`enforceGameTypeForPlayers(getForcedGameType())`);
//! the result is the number of players whose mode changed (0 with the setting off,
//! vanilla's default).

use std::sync::Arc;

use plank_brigadier::{Requirement, argument, literal};
use plank_types::{GameMode, TextComponent};

use super::gamemode::mode_name;
use crate::game::commands::arguments::GameModeArgument;
use crate::game::commands::{BuilderExt, CommandRegistry};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let gamemode = argument("gamemode", GameModeArgument).runs(registry, |context, exec| {
        let mode = *context.argument::<GameMode>("gamemode")?;
        Arc::make_mut(&mut exec.state().settings).game_mode = mode;
        exec.success(
            TextComponent::translatable("commands.defaultgamemode.success", vec![mode_name(mode)]),
            true,
        );
        // `enforceGameTypeForPlayers(getForcedGameType())`: with force-gamemode on,
        // every online player is put into the new default; the result counts them.
        let mut changed = 0;
        if exec.state().settings.force_gamemode {
            let mut targets: Vec<(i32, plank_ports::ConnectionId)> = exec
                .state()
                .players
                .iter()
                .map(|(connection, player)| (player.entity_id(), *connection))
                .collect();
            targets.sort_unstable();
            for (_, connection) in targets {
                if exec.state().set_player_game_mode(connection, mode) {
                    changed += 1;
                }
            }
        }
        Ok(changed.into())
    });
    let node = literal("defaultgamemode")
        .requires(Requirement::Level(LEVEL))
        .then(gamemode);
    registry.register(node);
}
