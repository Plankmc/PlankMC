//! The small play packets of `ServerGamePacketListenerImpl` that need the whole game
//! state: the advancement tab, the spectator menu teleport, the F3+F4 gamemode switch
//! and the difficulty packets, each with the official (Paper's) permission checks.

use plank_game::advancement::AdvancementManager;
use plank_ports::ConnectionId;
use plank_protocol::packets::play::{
    ChangeGameMode, LockDifficulty, PingRequest, PongResponse, SeenAdvancements,
    SelectAdvancementsTab, ServerboundChangeDifficulty, SetCamera, TeleportToEntity,
    seen_advancements_action,
};
use plank_protocol::types::VarInt;
use plank_types::{GameMode, TextComponent};
use tracing::warn;

use super::ServerState;
use super::chat;
use super::commands::feedback::{Delivery, admin_broadcast};
use super::player::{LevelTransition, Player};

/// `Commands.LEVEL_GAMEMASTERS` (the `COMMANDS_GAMEMASTER` permission).
const GAMEMASTER_LEVEL: u8 = 2;

impl ServerState {
    /// `handlePingRequest`: the play ping is echoed back at once.
    pub(crate) fn on_ping_request(&mut self, connection: ConnectionId, packet: &PingRequest) {
        if let Some(player) = self.players.get_mut(&connection) {
            player.send(&PongResponse { time: packet.time });
        }
    }

    /// `handleSeenAdvancements`: an opened tab selects it (when the server knows the
    /// advancement); anything else is ignored, as in vanilla.
    pub(crate) fn on_seen_advancements(
        &mut self,
        connection: ConnectionId,
        packet: &SeenAdvancements,
    ) {
        if packet.action.0 != seen_advancements_action::OPENED_TAB {
            return;
        }
        let Some(tab) = &packet.tab else {
            return;
        };
        let Some(index) = AdvancementManager::vanilla().by_id(&tab.to_string()) else {
            return;
        };
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let (changed, tab) = player.advancements_mut().select_tab(index);
        if changed {
            player.send(&SelectAdvancementsTab { tab });
        }
    }

    /// `handleTeleportToEntityPacket`: a spectator teleports to the entity (in the
    /// first level that has it), resetting its camera to itself first.
    pub(crate) fn on_teleport_to_entity(
        &mut self,
        connection: ConnectionId,
        packet: &TeleportToEntity,
    ) {
        if !self
            .players
            .get(&connection)
            .is_some_and(Player::is_spectator)
        {
            return;
        }
        let uuid = packet.entity.as_u128();
        for level in self.level_ids() {
            let found = self
                .players
                .values()
                .chain(self.levels.away.values())
                .find(|player| player.uuid().as_u128() == uuid && player.level() == level)
                .map(|player| (player.pos(), player.yaw(), player.pitch()))
                .or_else(|| {
                    self.in_level(level, false, |state| {
                        let id = state.block_changes.context.entities.id_of_uuid(uuid)?;
                        let entity = state.block_changes.context.entities.get(id)?;
                        Some((entity.base.pos, entity.base.yaw, entity.base.pitch))
                    })
                    .flatten()
                });
            let Some((pos, yaw, pitch)) = found else {
                continue;
            };
            if let Some(player) = self.players.get_mut(&connection)
                && player.camera().is_some()
            {
                player.set_camera_entity(None);
                let own = player.entity_id();
                player.send(&SetCamera {
                    camera_id: VarInt(own),
                });
            }
            self.change_level(connection, LevelTransition::new(level, pos, yaw, pitch));
            return;
        }
    }

    /// `handleChangeGameMode`: gamemasters only (Paper also accepts its plugin
    /// permission, which Plank does not have). The change and its feedback follow
    /// `GameModeCommand.setGameMode` for the player itself.
    pub(crate) fn on_change_game_mode(
        &mut self,
        connection: ConnectionId,
        packet: &ChangeGameMode,
    ) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let (uuid, name, display) = (
            player.uuid(),
            player.name().to_owned(),
            chat::display_name(player.name(), player.uuid()),
        );
        // The by-id table's zero default: anything but 0..=3 is survival.
        let mode = u8::try_from(packet.mode.0)
            .ok()
            .and_then(GameMode::from_id)
            .unwrap_or(GameMode::Survival);
        if self.op_level(uuid) < GAMEMASTER_LEVEL {
            warn!(
                "Player {name} tried to change game mode to {} without required permissions",
                mode.name()
            );
            return;
        }
        if !self.set_player_game_mode(connection, mode) {
            return;
        }
        let message = TextComponent::translatable(
            "commands.gamemode.success.self",
            vec![TextComponent::translatable(
                format!("gameMode.{}", mode.name()),
                Vec::<TextComponent>::new(),
            )],
        );
        let mut rcon = String::new();
        self.deliver(Delivery::Player(connection, message.clone()), &mut rcon);
        if self.feedback_rules().send_command_feedback {
            let broadcast = admin_broadcast(&display, message);
            let ops: Vec<ConnectionId> = self
                .players
                .iter()
                .filter(|(id, player)| **id != connection && self.is_op(player.uuid()))
                .map(|(id, _)| *id)
                .collect();
            for op in ops {
                self.deliver(Delivery::Player(op, broadcast.clone()), &mut rcon);
            }
        }
    }

    /// `handleChangeDifficulty`: Paper keeps the vanilla warning for players without
    /// the gamemaster permission but never applies a client's difficulty (its
    /// difficulty is per level), so nothing happens for anyone.
    pub(crate) fn on_change_difficulty(
        &mut self,
        connection: ConnectionId,
        packet: &ServerboundChangeDifficulty,
    ) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        if self.op_level(player.uuid()) >= GAMEMASTER_LEVEL {
            return;
        }
        let difficulty = match packet.difficulty.0 {
            0 => "peaceful",
            1 => "easy",
            2 => "normal",
            3 => "hard",
            _ => "?", // the by-id table wraps; the name only reaches the log
        };
        warn!(
            "Player {} tried to change difficulty to {difficulty} without required permissions",
            player.name()
        );
    }

    /// `handleLockDifficulty`: gamemasters (or the singleplayer owner, which a
    /// dedicated server has none of) set the lock; everyone else is ignored silently.
    pub(crate) fn on_lock_difficulty(&mut self, connection: ConnectionId, packet: &LockDifficulty) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        if self.op_level(player.uuid()) >= GAMEMASTER_LEVEL {
            self.set_difficulty_locked(packet.locked);
        }
    }
}
