//! `/gamemode <gamemode> [<target>]` (level 2; vanilla `GameModeCommand`).
//!
//! Without a target the source's player changes mode (`permissions.requires.player`
//! otherwise). Each player whose mode changes (`ServerPlayer.setGameMode`) gets its abilities,
//! everyone gets the tab list game mode, the player gets `game_event` `CHANGE_GAME_MODE` and the
//! abilities again. The feedback, broadcast to ops, is `commands.gamemode.success.self` (mode)
//! when the player is the source's entity; otherwise the player is told `gameMode.changed`
//! (mode) while `send_command_feedback` is on and the source gets
//! `commands.gamemode.success.other` (display name, mode). The mode is the translatable
//! `gameMode.<name>`. Players already in the mode are skipped; the result is the number of
//! players changed.

use plank_brigadier::{CommandSyntaxError, Requirement, argument, literal};
use plank_ports::ConnectionId;
use plank_protocol::packets::play::{PlayerInfoUpdate, player_info_action};
use plank_types::{GameMode, TextComponent};

use super::admin_common::players;
use crate::game::ServerState;
use crate::game::commands::arguments::world::{CommandWorld, PlayerView};
use crate::game::commands::arguments::{EntityArgument, GameModeArgument};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{BuilderExt, CommandRegistry, Exec, command_error_key};

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let target = argument("target", EntityArgument::players()).runs(registry, |context, exec| {
        let mode = *context.argument::<GameMode>("gamemode")?;
        let targets = players(context, exec, "target")?;
        Ok(set_mode(exec, &targets, mode).into())
    });
    let gamemode = argument("gamemode", GameModeArgument)
        .runs(registry, |context, exec| {
            let mode = *context.argument::<GameMode>("gamemode")?;
            let target = source_player(exec)?;
            Ok(set_mode(exec, &[target], mode).into())
        })
        .then(target);
    let node = literal("gamemode")
        .requires(Requirement::Level(LEVEL))
        .then(gamemode);
    registry.register(node);
}

/// The source's player (`getPlayerOrException`).
pub(super) fn source_player(exec: &mut Exec<'_>) -> Result<PlayerView, CommandSyntaxError> {
    let entity = exec.source().entity;
    entity
        .and_then(|connection| StateWorld::new(exec.state()).player(connection))
        .ok_or_else(|| command_error_key("permissions.requires.player", vec![]))
}

/// `GameType.getLongDisplayName()`: the translatable `gameMode.<name>`.
pub(super) fn mode_name(mode: GameMode) -> TextComponent {
    TextComponent::translatable(format!("gameMode.{}", mode.name()), vec![])
}

fn set_mode(exec: &mut Exec<'_>, targets: &[PlayerView], mode: GameMode) -> i32 {
    let mut count = 0;
    for target in targets {
        if !exec.state().set_player_game_mode(target.connection, mode) {
            continue;
        }
        let name = mode_name(mode);
        if exec.source().entity == Some(target.connection) {
            exec.success(
                TextComponent::translatable("commands.gamemode.success.self", vec![name]),
                true,
            );
        } else {
            if exec.state().feedback_rules().send_command_feedback {
                exec.system(
                    target.connection,
                    TextComponent::translatable("gameMode.changed", vec![name.clone()]),
                );
            }
            exec.success(
                TextComponent::translatable(
                    "commands.gamemode.success.other",
                    vec![target.display_name.clone(), name],
                ),
                true,
            );
        }
        count += 1;
    }
    count
}

impl ServerState {
    /// `ServerPlayer.setGameMode(mode)`: `false` when the player is gone or already in `mode`.
    /// Otherwise the abilities are sent, the tab list game mode goes to every player
    /// (`broadcastAll`, players set aside for another level included: tracking review 7),
    /// then the player gets `game_event` `CHANGE_GAME_MODE` and the abilities again; a
    /// switch to spectator also drops the shoulder entities, dismounts the player and
    /// stops the item in use (`removeEntitiesOnShoulder`, `stopRiding`, `stopUsingItem`).
    /// Entity tracking picks up the spectator change at its next tick.
    pub(crate) fn set_player_game_mode(
        &mut self,
        connection: ConnectionId,
        mode: GameMode,
    ) -> bool {
        let Some(player) = self.players.get_mut(&connection) else {
            return false;
        };
        if !player.change_game_mode(mode) {
            return false;
        }
        let update = PlayerInfoUpdate {
            actions: 1 << player_info_action::UPDATE_GAME_MODE,
            entries: vec![player.info_entry()],
        };
        let mut order: Vec<(i32, ConnectionId)> = self
            .players
            .iter()
            .chain(self.levels.away.iter())
            .map(|(connection, player)| (player.entity_id(), *connection))
            .collect();
        order.sort_unstable();
        for (_, receiver) in order {
            if let Some(receiver) = self
                .players
                .get_mut(&receiver)
                .or_else(|| self.levels.away.get_mut(&receiver))
            {
                receiver.send(&update);
            }
        }
        // `changeGameModeForPlayer` also refreshes the level's sleeping player list (a
        // spectator stops counting as an active player).
        self.update_sleeping_player_list();
        if let Some(player) = self.players.get_mut(&connection) {
            player.finish_game_mode_change();
        }
        // `ServerPlayer.setGameMode` to spectator: the shoulder entities come off, the
        // player stops riding, stops using its item and stops its location-based effects.
        // A spectator holds no leash, in whichever level the mob is; the mob asks at its
        // leash tick, so a player back before it keeps the leash.
        if let Some(uuid) = self
            .players
            .get(&connection)
            .map(crate::game::player::Player::uuid)
        {
            self.leash_holder_spectator(uuid, mode == GameMode::Spectator);
        }
        if mode == GameMode::Spectator {
            self.drop_shoulders_now(connection);
            crate::game::riding::dismount_now(self, connection);
            self.stop_using_item(connection);
            self.stop_location_effects(connection);
        }
        true
    }
}
