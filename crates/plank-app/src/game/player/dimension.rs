//! Changing level (M12): vanilla's `ServerPlayer.teleport(TeleportTransition)` with Paper's
//! changes, the API cross-level `/tp` and the portals call.
//!
//! [`ServerState::change_level`] moves a player to a [`LevelTransition`]'s level, position and
//! angles. A transition into the player's own level is a plain teleport
//! (`connection.teleport(destination, relatives)` and `resetPosition`). Into another level, in
//! Paper's order:
//!
//! 1. `game_event` 0 when the transition says the respawn block was missing; the client's load
//!    window restarts (Paper);
//! 2. `respawn` with the new level's spawn info, keeping everything (`KEEP_ALL_DATA`), then the
//!    difficulty and the permission level with the command tree;
//! 3. the player leaves the old level (`removePlayerImmediately`): it gets `remove_entities`
//!    for every entity it saw, its viewers forget it and its locator-bar links go; its chunk
//!    tickets there are released;
//! 4. in the new level: `player_position` (the transition's position, motion, angles and
//!    relative flags), the chunk view restarts around it (the centre); the item in use stops;
//!    the abilities; the level info ([`Player::send_level_info`]: border, time, default spawn,
//!    view distances, the level's weather, chunk load start, ticking state); Paper's
//!    `sendAllPlayerInfo` (window 0, every attribute, every synched data value, the held slot,
//!    the reduced-debug-info event and `immediate_respawn`); the active effects; the post
//!    effects; the arrival action ([`AfterTransition`]: the portal sound is level event 1032);
//!    the health, food and experience sentinels reset, so the next player tick sends them; the
//!    tracker and the locator bar take the player in, and its chunk tickets start there.
//!
//! The change may only run while no player is set aside (`game::levels`): from a level's tick
//! or a player's world packet it is queued ([`LevelChange::Queued`]) and runs when that work
//! ends, in the same tick ([`ServerState::run_queued_level_work`]). Respawns that cross levels
//! share the queue and the leaving step ([`ServerState::leave_level`]).

use crate::game::levels::holding_player;
use plank_game::environment::attributes;
use plank_game::world::WorldBorder;
use plank_ports::{ConnectionId, LevelId};
use plank_protocol::packets::play::block::LevelEvent;
use plank_protocol::packets::play::command::EntityEvent;
use plank_protocol::packets::play::{
    ChangeDifficulty, GameEvent, InitializeBorder, PostEffects, RemoveEntities, Respawn,
    SetChunkCacheCenter, SetChunkCacheRadius, SetEntityData, SetHeldSlot, SetSimulationDistance,
    UpdateAttributes, game_event,
};
use plank_protocol::types::{VarInt, VarLong};
use plank_types::{BlockPos, Vec3};

use super::super::ServerState;
use super::super::chunk_view::ChunkTracker;
use super::super::world::World;
use super::{Player, chunk_of};
use crate::ServerSettings;

/// `ClientboundRespawnPacket.KEEP_ALL_DATA`: attributes and entity data.
const KEEP_ALL_DATA: u8 = 3;
/// `game_event` `NO_RESPAWN_BLOCK_AVAILABLE`.
const NO_RESPAWN_BLOCK_AVAILABLE: u8 = 0;
/// Level event 1032: the portal travel sound (`PLAY_PORTAL_SOUND`).
const PORTAL_TRAVEL_EVENT: i32 = 1032;
/// Entity event 22: reduced debug info on.
const REDUCED_DEBUG_INFO_ON: i8 = 22;
/// Entity event 23: reduced debug info off.
const REDUCED_DEBUG_INFO_OFF: i8 = 23;

/// What runs once the player has arrived (vanilla's `PostTeleportTransition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(dead_code, reason = "M12: not every arrival action has a caller yet")]
pub(crate) enum AfterTransition {
    /// `DO_NOTHING`.
    #[default]
    Nothing,
    /// `PLAY_PORTAL_SOUND`: level event 1032 to the player.
    PortalSound,
    /// `PLACE_PORTAL_TICKET`: a `portal` ticket (M12 Q2) on the chunk of the arrival block.
    PortalTicket,
    /// `PLAY_PORTAL_SOUND.then(PLACE_PORTAL_TICKET)`.
    PortalSoundAndTicket,
    /// `PLAY_PORTAL_SOUND.then(e -> e.placePortalTicket(pos))`: the ticket on the chunk of a
    /// found exit portal block.
    PortalSoundAndTicketAt(BlockPos),
    /// The rest of an ender pearl's hit once its owner arrived (M12 Q3,
    /// [`ServerState::pearl_landing`]); `cooldown` when the pearl was on portal cooldown.
    PearlLanding {
        /// The pearl was on portal cooldown.
        cooldown: bool,
    },
}

impl AfterTransition {
    /// Whether the portal sound plays.
    fn plays_sound(self) -> bool {
        matches!(
            self,
            Self::PortalSound | Self::PortalSoundAndTicket | Self::PortalSoundAndTicketAt(_)
        )
    }

    /// The chunk the portal ticket goes on for a player arriving at `arrival`, if any.
    pub(in crate::game) fn ticket(self, arrival: Vec3) -> Option<plank_types::ChunkPos> {
        match self {
            Self::PortalTicket | Self::PortalSoundAndTicket => Some(chunk_of(arrival)),
            Self::PortalSoundAndTicketAt(pos) => Some(pos.chunk()),
            Self::Nothing | Self::PortalSound | Self::PearlLanding { .. } => None,
        }
    }
}

/// Where a player goes (vanilla's `TeleportTransition`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LevelTransition {
    /// The destination level.
    pub level: LevelId,
    /// The position, or for each axis in `relatives` the offset from the player's own.
    pub pos: Vec3,
    /// The motion the player arrives with (`deltaMovement`).
    pub motion: Vec3,
    /// The yaw, or its offset when `relatives` has `Y_ROT`.
    pub yaw: f32,
    /// The pitch, or its offset when `relatives` has `X_ROT`.
    pub pitch: f32,
    /// The `player_position` relative flags (`plank_protocol::packets::play::relative`).
    pub relatives: i32,
    /// The configured respawn block was missing (`game_event` 0 first).
    pub missing_respawn_block: bool,
    /// What runs on arrival.
    pub after: AfterTransition,
    /// `TeleportTransition.asPassenger`: the traveller rides a vehicle that crosses with it
    /// (tracking review 4), so the level change keeps the riding link instead of leaving
    /// the vehicle first.
    pub as_passenger: bool,
    /// `ServerPlayer.teleportTo` resets the flying counter on success (`resetFlyingTicks`);
    /// a transition through `ServerPlayer.teleport` (a portal, a pearl, a respawn) does not.
    pub reset_flying_ticks: bool,
}

#[allow(
    dead_code,
    reason = "M12: cross-level `/tp` (C2) and the portals (Q2) build them"
)]
impl LevelTransition {
    /// An absolute transition to `pos` in `level` with the given angles, no motion and
    /// nothing after.
    pub(crate) fn new(level: LevelId, pos: Vec3, yaw: f32, pitch: f32) -> Self {
        Self {
            level,
            pos,
            motion: Vec3::new(0.0, 0.0, 0.0),
            yaw,
            pitch,
            relatives: 0,
            missing_respawn_block: false,
            after: AfterTransition::Nothing,
            as_passenger: false,
            reset_flying_ticks: false,
        }
    }

    /// The same transition with `relatives` flags.
    #[must_use]
    pub(crate) fn with_relatives(mut self, relatives: i32) -> Self {
        self.relatives = relatives;
        self
    }

    /// The same transition arriving with `motion`.
    #[must_use]
    pub(crate) fn with_motion(mut self, motion: Vec3) -> Self {
        self.motion = motion;
        self
    }

    /// The same transition with `after` on arrival.
    #[must_use]
    pub(crate) fn with_after(mut self, after: AfterTransition) -> Self {
        self.after = after;
        self
    }

    /// The same transition as a `ServerPlayer.teleportTo`: the flying counter restarts on
    /// arrival.
    #[must_use]
    pub(crate) fn with_reset_flying_ticks(mut self) -> Self {
        self.reset_flying_ticks = true;
        self
    }
}

/// What [`ServerState::change_level`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LevelChange {
    /// The player is in the destination level.
    Moved,
    /// The destination is the player's level: a plain teleport.
    SameLevel,
    /// Called while the game works on one level with the others' players set aside (a level
    /// tick or a player's world packet): the change runs when that work ends, in this tick.
    Queued,
    /// No such player, a removed (dead) player, or a level that is not loaded.
    Refused,
}

/// Level work that waits until no player is set aside.
#[derive(Debug, Clone)]
pub(crate) enum QueuedLevelWork {
    /// A [`ServerState::change_level`].
    Change(ConnectionId, LevelTransition),
    /// A [`ServerState::respawn_player`].
    Respawn(ConnectionId),
    /// A [`ServerState::award_player_kill`] for a killer in another level.
    PlayerKill(Box<super::death::PlayerKill>),
    /// A [`ServerState::teleport_spectators`] of a level's watchers.
    Spectators(LevelId, i32, LevelTransition),
}

impl ServerState {
    /// A player whose exit from the end waits for chunks has, officially, already arrived:
    /// a change to `level` replaces the arrival (`player::respawn_hold`). Returns the
    /// entities its client is still to be told to remove.
    fn replace_exit_wait(&mut self, connection: ConnectionId, level: LevelId) -> Vec<i32> {
        if !self
            .players
            .get(&connection)
            .is_some_and(Player::awaiting_exit)
        {
            return Vec::new();
        }
        if self.player_level(connection) == Some(level) {
            self.cancel_exit_wait(connection);
            return Vec::new();
        }
        self.drop_exit_journey(connection);
        self.players
            .get_mut(&connection)
            .map_or_else(Vec::new, Player::end_exit_wait)
    }

    /// `ServerPlayer.teleport(transition)` for the player on `connection`; see the module
    /// documentation.
    pub(crate) fn change_level(
        &mut self,
        connection: ConnectionId,
        transition: LevelTransition,
    ) -> LevelChange {
        if !self.has_level(transition.level) || !self.is_placed(connection) {
            return LevelChange::Refused;
        }
        if self.players_parked() {
            self.queue_level_work(QueuedLevelWork::Change(connection, transition));
            return LevelChange::Queued;
        }
        let kept = self.replace_exit_wait(connection, transition.level);
        // M11d SK-R3: a player changing level leaves its vehicle first, unless it travels
        // as the vehicle's passenger (`asPassenger` keeps the vehicle).
        if !transition.as_passenger {
            super::super::riding::dismount_now(self, connection);
        }
        let Some(old_level) = self.player_level(connection) else {
            return LevelChange::Refused;
        };
        if self
            .players
            .get(&connection)
            .is_none_or(Player::body_removed)
        {
            return LevelChange::Refused;
        }
        if old_level == transition.level {
            self.in_level(old_level, true, |state| {
                state.teleport_in_level(connection, &transition);
            });
            return LevelChange::SameLevel;
        }
        let op_level = self
            .players
            .get(&connection)
            .map_or(0, |player| self.op_level(player.uuid()));
        let tree = self.commands.tree_packet(op_level);
        let spawn = match (
            self.players.get(&connection),
            self.level_world(transition.level),
        ) {
            (Some(player), Some(world)) => player.spawn_info(world),
            _ => return LevelChange::Refused,
        };
        self.in_level(old_level, true, |state| {
            let level = &state.world.level_state;
            let difficulty = ChangeDifficulty {
                difficulty: VarInt(i32::from(level.difficulty().id())),
                locked: level.difficulty_locked(),
            };
            if let Some(player) = state.players.get_mut(&connection) {
                if transition.missing_respawn_block {
                    player.send(&GameEvent {
                        event: NO_RESPAWN_BLOCK_AVAILABLE,
                        param: 0.0,
                    });
                }
                // `isChangingDimension` until the client confirms the teleport (M12 Q3).
                // Paper restarts the client-load timer before the Respawn packet (its
                // ServerPlayer patch), so the hurt gate stays closed until the client
                // loads the new level or the 60-tick fallback runs out.
                player.movement.changing_level = true;
                player.movement.restart_load_timer_after_respawn();
                player.send(&Respawn {
                    spawn,
                    data_to_keep: KEEP_ALL_DATA,
                });
                player.send(&difficulty);
                player.send_permission_level(op_level, &tree);
            }
            state.leave_level(connection);
            if let Some(player) = state.players.get_mut(&connection) {
                for id in kept {
                    player.send(&RemoveEntities::single(id));
                }
            }
        });
        // `ServerPlayer.changeDimension`: entering the nether from the overworld
        // records where it was entered (in overworld coordinates).
        let entered_pos = self.players.get(&connection).map(Player::pos);
        if old_level.name() == Some("minecraft:overworld")
            && transition.level.name() == Some("minecraft:the_nether")
            && let (Some(player), Some(pos)) = (self.players.get_mut(&connection), entered_pos)
        {
            player.living_mut().entered_nether_position = Some(pos);
        }
        if let Some(player) = self.players.get_mut(&connection) {
            player.set_level(transition.level);
        }
        self.in_level(transition.level, true, |state| {
            state.arrive_in_level(connection, &transition);
        });
        if let (Some(from), Some(to)) = (old_level.name(), transition.level.name()) {
            self.trigger(
                connection,
                crate::game::advancements::TriggerEvent::ChangedDimension {
                    from: from.to_owned(),
                    to: to.to_owned(),
                },
            );
            self.nether_travel_triggers(connection, from, to);
        }
        if let Some(entity_id) = self.players.get(&connection).map(Player::entity_id) {
            self.teleport_spectators(old_level, entity_id, transition);
        }
        LevelChange::Moved
    }

    /// `triggerDimensionChangeTriggers`' nether part: returning from the nether fires
    /// the travel trigger from the entry position; leaving the nether clears it.
    pub(in crate::game) fn nether_travel_triggers(
        &mut self,
        connection: ConnectionId,
        from: &str,
        to: &str,
    ) {
        let entered = self.players.get_mut(&connection).and_then(|player| {
            let entered = player.living_mut().entered_nether_position.take();
            if to == "minecraft:the_nether" {
                player.living_mut().entered_nether_position = entered;
            }
            entered
        });
        if from == "minecraft:the_nether"
            && to == "minecraft:overworld"
            && let Some(start) = entered
        {
            let pos = self
                .players
                .get(&connection)
                .map_or(Vec3::ZERO, Player::pos);
            self.trigger(
                connection,
                crate::game::advancements::TriggerEvent::Facts {
                    trigger: plank_game::award::trigger::NETHER_TRAVEL,
                    facts: Box::new(plank_game::award::TriggerFacts {
                        start_position: Some(start),
                        position: Some(pos),
                        ..plank_game::award::TriggerFacts::default()
                    }),
                },
            );
        }
    }

    /// The player on `connection` leaves the level worked on (`removePlayerImmediately`): it
    /// gets `remove_entities` for every entity it saw, its viewers forget it, its locator-bar
    /// links go, its proxy leaves the entity index and its chunk tickets are released.
    pub(in crate::game) fn leave_level(&mut self, connection: ConnectionId) {
        self.tracking
            .remove_dead_player(connection, &mut self.players);
        self.world.chunks.remove_player(connection, self.tick_count);
        if let Some(player) = self.players.get(&connection) {
            self.block_changes
                .context
                .entities
                .remove_player(player.entity_id());
        }
    }

    /// [`ServerState::leave_level`] for a player whose exit waits: its own client is told
    /// nothing yet. Returns the entities it shows.
    pub(in crate::game) fn leave_level_keeping_view(
        &mut self,
        connection: ConnectionId,
    ) -> Vec<i32> {
        let seen = self.tracking.unpair_viewer(connection, &mut self.players);
        self.world.chunks.remove_player(connection, self.tick_count);
        if let Some(player) = self.players.get(&connection) {
            self.block_changes
                .context
                .entities
                .remove_player(player.entity_id());
        }
        seen
    }

    /// Step 4 of the module documentation, once the game works on the new level.
    fn arrive_in_level(&mut self, connection: ConnectionId, transition: &LevelTransition) {
        let Some(player) = self.players.remove(&connection) else {
            return;
        };
        let center = holding_player(
            self,
            |s| &mut s.players,
            connection,
            player,
            |s, player| {
                player.teleport_to_destination(
                    transition.pos,
                    transition.motion,
                    transition.yaw,
                    transition.pitch,
                    transition.relatives,
                );
                if transition.reset_flying_ticks {
                    player.reset_flying_ticks();
                }
                // The client dropped every chunk: the view starts over around the new position.
                let view = player.view_for(&s.settings, chunk_of(player.pos()));
                player.chunks = ChunkTracker::new(view);
                player.send(&SetChunkCacheCenter {
                    x: VarInt(view.center.x),
                    z: VarInt(view.center.z),
                });
                player.living.use_state.stop();
                player.send_abilities();
                player.send_level_info(&s.settings, &s.world);
                player.send_all_player_info_after_teleport(&s.world);
                // The entity is the same in the new level: its shift flag goes with it.
                let shift = s.tracking.is_holding_shift(connection);
                s.tracking.add_player(player, &s.players);
                if shift {
                    s.tracking.set_shift_key(connection, true);
                }
                player.take_moved_chunk();
                player.ticket_chunk()
            },
        );
        self.resend_player_effects(connection);
        if let Some(player) = self.players.get_mut(&connection) {
            // `sendPostEffects`: none.
            player.send(&PostEffects {
                effects: Vec::new(),
            });
            if transition.after.plays_sound() {
                player.send(&portal_sound());
            }
            if let Some(chunk) = transition.after.ticket(player.pos()) {
                self.world.chunks.add_portal_ticket(chunk);
            }
            // `lastSentExp`, `lastSentHealth` and `lastSentFood` = -1: the next player tick
            // sends them.
            player.living.experience.force_sync();
            player.reset_health_sync();
        }
        // `ChunkMap.skipPlayer`: a spectator generates no chunks while the rule is off.
        let ignored = self
            .players
            .get(&connection)
            .is_some_and(super::Player::is_spectator)
            && !self
                .world
                .level_state
                .rules()
                .get_bool("spectators_generate_chunks");
        self.world
            .chunks
            .add_player_with(connection, center, self.tick_count, ignored);
        // Moonrise schedules the new tickets' loads at once.
        self.world.chunks.issue_loads_now(self.storage.as_ref());
        if let AfterTransition::PearlLanding { cooldown } = transition.after {
            self.pearl_landing(connection, cooldown);
        }
    }

    /// A transition into the player's own level, once the game works on it: the teleport,
    /// then the moved tickets, entity tracking and the locator bar like any position change.
    fn teleport_in_level(&mut self, connection: ConnectionId, transition: &LevelTransition) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let before = player.pos();
        player.teleport_to_destination(
            transition.pos,
            transition.motion,
            transition.yaw,
            transition.pitch,
            transition.relatives,
        );
        if transition.reset_flying_ticks {
            player.reset_flying_ticks();
        }
        if transition.after.plays_sound() {
            player.send(&portal_sound());
        }
        let ticket = transition.after.ticket(player.pos());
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
            self.world.chunks.issue_loads_now(self.storage.as_ref());
        }
        self.tracking.on_packet(
            connection,
            super::super::tracking::PacketInput::Other,
            Some(before),
            &mut self.players,
        );
        if let Some(chunk) = ticket {
            self.world.chunks.add_portal_ticket(chunk);
            self.world.chunks.issue_loads_now(self.storage.as_ref());
        }
        if let AfterTransition::PearlLanding { cooldown } = transition.after {
            self.pearl_landing(connection, cooldown);
        }
    }

    /// Queues level work until no player is set aside (see the module documentation).
    pub(in crate::game) fn queue_level_work(&mut self, work: QueuedLevelWork) {
        self.levels.queued.push(work);
    }

    /// Runs the queued level work in the order it was asked for. Call it where no player is
    /// set aside (after a level's tick phases and after a player's packet).
    pub(in crate::game) fn run_queued_level_work(&mut self) {
        if self.players_parked() {
            return;
        }
        while !self.levels.queued.is_empty() {
            let queued = std::mem::take(&mut self.levels.queued);
            for work in queued {
                match work {
                    QueuedLevelWork::Change(connection, transition) => {
                        self.change_level(connection, transition);
                    }
                    QueuedLevelWork::Respawn(connection) => self.respawn_player(connection),
                    QueuedLevelWork::Spectators(old_level, target, transition) => {
                        self.teleport_spectators(old_level, target, transition);
                    }
                    QueuedLevelWork::PlayerKill(kill) => {
                        if let Some(level) = self.player_level(kill.killer) {
                            self.in_level(level, false, |state| state.award_player_kill(*kill));
                        }
                    }
                }
            }
        }
    }
}

/// `ClientboundInitializeBorderPacket` for a level's border: its centre, current size,
/// target and remaining lerp time, the server's absolute maximum size
/// (`getAbsoluteMaxWorldSize`, 29,999,984) and the warnings.
pub(in crate::game) fn border_packet(border: &WorldBorder) -> InitializeBorder {
    InitializeBorder {
        center_x: border.center_x(),
        center_z: border.center_z(),
        old_size: border.size(),
        new_size: border.lerp_target(),
        lerp_time: VarLong(border.lerp_time()),
        absolute_max_size: VarInt(border.absolute_max_size()),
        warning_blocks: VarInt(border.warning_blocks()),
        warning_time: VarInt(border.warning_time()),
    }
}

/// `PLAY_PORTAL_SOUND`'s level event (at the origin, not global).
fn portal_sound() -> LevelEvent {
    LevelEvent {
        event: PORTAL_TRAVEL_EVENT,
        pos: BlockPos::new(0, 0, 0),
        data: 0,
        global: false,
    }
}

impl Player {
    /// Puts the player in `level` (`setServerLevel`). The caller moves the player's chunk
    /// tickets, entity tracking and chunk view ([`ServerState::change_level`]).
    pub(in crate::game) fn set_level(&mut self, level: LevelId) {
        self.level = level;
    }

    /// `PlayerList.sendLevelInfo` with Paper's changes for the level `world`: the border, the
    /// time, the default spawn position (the world spawn), the view and simulation distances,
    /// the level's weather (`CraftBukkit`'s player weather: in a level without weather, clear
    /// with both levels 0), the chunk load start and the ticking state.
    pub(super) fn send_level_info(&mut self, settings: &ServerSettings, world: &World) {
        let level = &world.level_state;
        self.send(&border_packet(&world.border()));
        self.send(&level.set_time_packet());
        self.send(&level.spawn_packet());
        self.send(&SetChunkCacheRadius {
            radius: VarInt(i32::from(settings.view_distance)),
        });
        self.send(&SetSimulationDistance {
            distance: VarInt(i32::from(settings.simulation_distance)),
        });
        let has_weather = attributes::dimension(world.dimension().name)
            .is_none_or(attributes::Dimension::can_have_weather);
        if has_weather {
            for event in level.weather().respawn_events() {
                self.send(&event);
            }
        } else {
            for event in [
                game_event::STOP_RAINING,
                game_event::RAIN_LEVEL_CHANGE,
                game_event::THUNDER_LEVEL_CHANGE,
            ] {
                self.send(&GameEvent { event, param: 0.0 });
            }
        }
        self.send(&GameEvent {
            event: game_event::LEVEL_CHUNKS_LOAD_START,
            param: 0.0,
        });
        self.send(&world.ticking.state_packet());
        self.send(&world.ticking.step_packet());
    }

    /// Paper's `PlayerList.sendAllPlayerInfo`: window 0, every attribute (the maximum health
    /// as its scaled snapshot), every synched data value, the held slot, the reduced debug
    /// info event and `game_event` `IMMEDIATE_RESPAWN`.
    fn send_all_player_info_after_teleport(&mut self, world: &World) {
        self.send_inventory_menu();
        self.send(&UpdateAttributes {
            entity_id: VarInt(self.entity_id),
            attributes: self.all_attributes(),
        });
        self.send(&SetEntityData {
            entity_id: VarInt(self.entity_id),
            items: self.all_entity_data(),
        });
        self.send(&SetHeldSlot {
            slot: VarInt(i32::from(self.inventory.items.selected())),
        });
        let rules = world.level_state.rules();
        self.send(&EntityEvent {
            entity_id: self.entity_id,
            event: if rules.get_bool("reduced_debug_info") {
                REDUCED_DEBUG_INFO_ON
            } else {
                REDUCED_DEBUG_INFO_OFF
            },
        });
        self.send(&GameEvent {
            event: game_event::IMMEDIATE_RESPAWN,
            param: if rules.get_bool("immediate_respawn") {
                1.0
            } else {
                0.0
            },
        });
    }

    /// `lastSentHealth` and `lastSentFood` = -1: the next living tick sends `set_health`.
    fn reset_health_sync(&mut self) {
        self.movement.vitals.health_sync = plank_game::living::tick::HealthSync::new();
    }
}
