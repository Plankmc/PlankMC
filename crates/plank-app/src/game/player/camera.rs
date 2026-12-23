//! The spectator camera (`ServerPlayer.setCamera` and the camera part of its tick): while a
//! spectator watches an entity the server keeps the spectator where that entity is, the shift
//! key or the target's death or removal gives it its own view back, and a target that changes
//! level takes its watchers along (`Entity.teleportSpectators`).

use plank_game::entity::portal_alive;
use plank_ports::{ConnectionId, LevelId};
use plank_protocol::packets::play::SetCamera;
use plank_protocol::types::VarInt;
use plank_types::Vec3;

use super::super::ServerState;
use super::super::tracking::PacketInput;
use super::Player;
use super::dimension::{AfterTransition, LevelChange, LevelTransition, QueuedLevelWork};

impl ServerState {
    /// The camera part of the tick of `watchers`, the players watching another entity: each
    /// moves to its target, then leaves it with the shift key held; a target that is dead or
    /// no longer in the level is left at once.
    pub(in crate::game) fn tick_spectator_cameras(&mut self, mut watchers: Vec<ConnectionId>) {
        watchers.sort_unstable();
        for connection in watchers {
            let Some(target) = self.players.get(&connection).and_then(Player::camera) else {
                continue;
            };
            let Some((pos, yaw, pitch)) = self.living_camera_target(target) else {
                self.reset_camera(connection);
                continue;
            };
            self.follow_camera(connection, pos, yaw, pitch);
            // `wantsToStopRiding`: the shared shift flag.
            if self.tracking.is_holding_shift(connection) {
                self.reset_camera(connection);
            }
        }
    }

    /// Where the alive entity `id` of the level is and looks.
    fn living_camera_target(&self, id: i32) -> Option<(Vec3, f32, f32)> {
        if let Some(player) = self.players.values().find(|p| p.entity_id() == id) {
            // A target whose exit from the end waits for chunks is alive: its watchers stay
            // with it and go where it arrives.
            let alive = !player.is_disconnected()
                && (!player.body_removed() || player.awaiting_exit())
                && !player.is_dead();
            return alive.then(|| (player.pos(), player.yaw(), player.pitch()));
        }
        let entity = self.block_changes.context.entities.get(id)?;
        portal_alive(entity).then_some((entity.base.pos, entity.base.yaw, entity.base.pitch))
    }

    /// The spectator on `connection` is where its camera is: position, rotation and, when it
    /// moved, its chunk view, tickets and tracking. The client gets no position packet.
    fn follow_camera(&mut self, connection: ConnectionId, pos: Vec3, yaw: f32, pitch: f32) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let before = player.pos();
        player.set_pos(pos);
        player.snap_rotation(yaw, pitch);
        if player.pos() != before {
            self.recentre_spectator(connection, before);
        }
    }

    /// `getChunkSource().move` of the spectator that was at `before`.
    fn recentre_spectator(&mut self, connection: ConnectionId, before: Vec3) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        player.update_chunk_center(&self.settings);
        if let Some(center) = player.take_moved_chunk() {
            // `ChunkMap.skipPlayer`: a spectator generates no chunks while the rule is off.
            let ignored = player.is_spectator()
                && !self
                    .world
                    .level_state
                    .rules()
                    .get_bool("spectators_generate_chunks");
            self.world
                .chunks
                .move_player_with(connection, center, self.tick_count, ignored);
        }
        self.tracking.on_packet(
            connection,
            PacketInput::Other,
            Some(before),
            &mut self.players,
        );
    }

    /// `setCamera(target)` for the other entity `id` at `pos`: the spectator is teleported
    /// there, keeping its rotation, then told to watch it.
    pub(in crate::game) fn watch_entity(&mut self, connection: ConnectionId, id: i32, pos: Vec3) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let before = player.pos();
        let (yaw, pitch) = (player.yaw(), player.pitch());
        player.command_teleport(pos, yaw, pitch, 0);
        self.recentre_spectator(connection, before);
        if let Some(player) = self.players.get_mut(&connection) {
            player.set_camera_entity(Some(id));
            player.send(&SetCamera {
                camera_id: VarInt(id),
            });
        }
    }

    /// `setCamera(this)`: nothing for a player already on its own view.
    pub(in crate::game) fn reset_camera(&mut self, connection: ConnectionId) {
        if let Some(player) = self.players.get_mut(&connection) {
            player.reset_camera_to_self();
        }
    }

    /// `Entity.teleportSpectators`: every spectator of `old_level` watching `target`, which
    /// went to another level by `transition`, goes there too and gets its own view back.
    pub(in crate::game) fn teleport_spectators(
        &mut self,
        old_level: LevelId,
        target: i32,
        mut transition: LevelTransition,
    ) {
        let watching =
            |player: &Player| player.level() == old_level && player.camera() == Some(target);
        if !self
            .players
            .values()
            .chain(self.levels.away.values())
            .any(watching)
        {
            return;
        }
        if self.players_parked() {
            self.queue_level_work(QueuedLevelWork::Spectators(old_level, target, transition));
            return;
        }
        let mut watchers: Vec<ConnectionId> = self
            .players
            .iter()
            .filter(|(_, player)| watching(player))
            .map(|(connection, _)| *connection)
            .collect();
        watchers.sort_unstable();
        // The rest of a pearl's hit is its owner's alone.
        if matches!(transition.after, AfterTransition::PearlLanding { .. }) {
            transition.after = AfterTransition::Nothing;
        }
        for connection in watchers {
            if self.change_level(connection, transition) == LevelChange::Moved {
                self.reset_camera(connection);
            }
        }
    }
}
