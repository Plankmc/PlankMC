//! Respawn (M10 design D32, S9): `client_command` `PERFORM_RESPAWN` (refused while alive), the
//! respawn position, the player rebuilt with the same id (`restoreFrom`), the packet sequence
//! of S9, `immediate_respawn`; and the spawn points beds and anchors set.
//!
//! [`ServerState::respawn_player`] (`PlayerList.respawn`):
//!
//! 1. a body still in the level is removed at once, without entity event 60 (a respawn within
//!    20 ticks of the death, `immediate_respawn`);
//! 2. the level and position (M12: `findRespawnPositionAndUseSpawnBlock`): in the level the
//!    respawn configuration names, when it is loaded, [`find_respawn`] (a bed's stand-up
//!    position where beds set the spawn, a forced point, an anchor's charge where anchors
//!    work); otherwise the world spawn's level (the overworld) at the world spawn — with
//!    the `respawn_radius` fuzz ([`world_spawn_position`], its radius cut to the world
//!    border) unless the default game mode skips the walk (adventure: the height fix-up;
//!    spectator since 26.4: the spawn block's bottom centre) — and the world spawn's
//!    angles. A
//!    configured point that is missing or obstructed sends `game_event` 0 first and clears the
//!    configuration (Paper, SPIGOT-5988). A respawn in another level leaves the old one first
//!    (`removePlayerImmediately`, `game::player::dimension`). The respawn first waits, on the
//!    death screen, until the chunks it reads are loaded (M12 SP, `player::respawn_hold`:
//!    vanilla loads them on the spot; an exit from the end waits out of the level);
//! 3. `restoreFrom`: a fresh living state (full health, new food, no effects) keeping the
//!    attribute base values, the respawn data and last death location and the enchantment
//!    seed; the inventory, experience and score only with `keep_inventory` (or for a
//!    spectator); the ender chest and the recipe book stay with the player;
//! 4. the packets of S9: abilities, Paper's `max_health` snapshot, `respawn` (keep nothing,
//!    the last death location), the position, the default spawn position (always the world
//!    spawn), difficulty, experience, the level info (border, time, spawn, weather, chunk
//!    load start), the ticking state, the permission level, the chunk centre, window 0 twice,
//!    the held slot, the reduced-debug-info event (22 or 23), `game_event` 11 with
//!    `immediate_respawn`, the abilities again and the command tree; the living tick's
//!    sentinels send `set_health` and the tracker pairs the player with the others again;
//! 5. a respawn at an anchor plays `block.respawn_anchor.deplete` to the player at the
//!    anchor's corner (vanilla passes the block coordinates as they are); the load window
//!    restarts (60 ticks or `player_loaded`); hardcore worlds turn the player into a spectator.
//!
//! **After the end credits** (M12 Q3, `keepAllPlayerData`): `PERFORM_RESPAWN` from a player
//! watching them (`wonGame`) respawns it alive: the respawn point without using an anchor's
//! charge, nothing reset (Paper reuses the player; the sent health, food and experience and
//! the load window start over), `respawn` keeping the attribute modifiers (1), no hardcore
//! spectator mode and no anchor sound.
//!
//! A respawn may cross levels, so it runs while no player is set aside: the packet dispatch
//! hands `client_command` over unparked, and a respawn asked for while players are parked
//! waits for the end of that level's work (`game::player::dimension`).

use crate::game::levels::holding_player;
use plank_data::registry::{static_registry, synced_registry};
use plank_game::attribute::definitions::names;
use plank_game::living::LivingState;
use plank_game::living::respawn::{
    RespawnConfig, RespawnTarget, find_respawn_with, fixup_spawn_height, spawn_radius_for_border,
    world_spawn_position,
};
use plank_game::living::tick::{HealthSync, PlayerBody};
use plank_game::loot::random::RandomSource;
use plank_game::world::events::SoundSource;
use plank_items::ItemStack;
use plank_ports::{ConnectionId, LevelId};
use plank_protocol::packets::play::block::sound_coord;
use plank_protocol::packets::play::command::{EntityEvent, entity_event};
use plank_protocol::packets::play::entity::pose;
use plank_protocol::packets::play::{
    self, AttributeModifier, AttributeSnapshot, ChangeDifficulty, EntityDataItem, EntityDataValue,
    GameEvent, GlobalPos, PlayerInfoUpdate, Respawn, SetChunkCacheCenter, SetEntityData,
    SetExperience, SetHeldSlot, Sound, SoundEventRef, SpawnInfo, SystemChat, UpdateAttributes,
    game_event, player_info_action,
};
use plank_protocol::types::VarInt;
use plank_types::{BlockPos, GameMode, Identifier, TextComponent, Vec3};

use super::super::ServerState;
use super::super::chunk_view::ChunkTracker;
use super::super::world::World;
use super::dimension::QueuedLevelWork;
use super::living::max_health_snapshot;
use super::respawn_hold::RespawnReadiness;
use super::{Player, chunk_of, id};
use crate::ServerSettings;

/// `game_event` `NO_RESPAWN_BLOCK_AVAILABLE`.
const NO_RESPAWN_BLOCK_AVAILABLE: u8 = 0;
/// Entity event 22: reduced debug info on.
const REDUCED_DEBUG_INFO_ON: i8 = 22;
/// Entity event 23: reduced debug info off.
const REDUCED_DEBUG_INFO_OFF: i8 = 23;
/// The inventory indices a respawn without `keep_inventory` empties (the 36 slots and the
/// equipment).
const INVENTORY_SLOTS: std::ops::RangeInclusive<usize> = 0..=42;

/// How the world-spawn respawn finds its position (`PlayerSpawnFinder.findSpawn`): with an
/// adventure default game type there is no walk, only the height fix-up at the spawn; with
/// a spectator default game type there is none since 26.4 either — the spawn block's bottom
/// centre itself. Otherwise the `respawn_radius` walk, its radius cut to the distance to
/// the world border.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SpawnWalk {
    /// The radius walk (`findSpawn`'s finder).
    Walk,
    /// `fixupSpawnHeight` at the spawn (adventure default).
    Fixup,
    /// The spawn block's bottom centre (spectator default, 26.4).
    Centre,
}

/// What a respawn keeps of the player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keep {
    /// A respawn after death: the inventory, experience and score with `keep_inventory`.
    Inventory(bool),
    /// The respawn after the end credits (`keepAllPlayerData`): everything.
    All,
}

/// Where the respawn puts the player.
struct Destination {
    level: LevelId,
    pos: Vec3,
    yaw: f32,
    pitch: f32,
    /// The configured point is missing (`game_event` 0).
    missing: bool,
    /// The anchor whose charge was used (the deplete sound).
    anchor: Option<BlockPos>,
}

impl ServerState {
    /// `client_command` `PERFORM_RESPAWN` from `connection`; see the module documentation.
    pub(in crate::game) fn respawn_player(&mut self, connection: ConnectionId) {
        if self.players_parked() {
            self.queue_level_work(QueuedLevelWork::Respawn(connection));
            return;
        }
        let Some(old_level) = self.player_level(connection) else {
            return;
        };
        // M12 Q3: after the end credits, the respawn keeps everything (`keepAllPlayerData`).
        let won = self.players.get(&connection).is_some_and(Player::won_game);
        if !won && !self.players.get(&connection).is_some_and(Player::is_dead) {
            return;
        }
        // M12 SP: vanilla loads the chunks the respawn position reads before it answers
        // (`managedBlock` on the spawn finder); Plank holds the respawn until they are loaded.
        let RespawnReadiness::Go(first) = self.respawn_chunks_ready(connection) else {
            return;
        };
        if won && let Some(player) = self.players.get_mut(&connection) {
            player.won_game = false;
        }
        // Vanilla respawns into a new player object: the old one holds nothing any more.
        if let Some(uuid) = self.players.get(&connection).map(Player::uuid) {
            self.leash_holder_gone(uuid);
        }
        self.in_level(old_level, true, |state| {
            if state
                .players
                .get(&connection)
                .is_some_and(|player| player.is_dead() && !player.body_removed())
            {
                state.remove_dead_body(connection, false);
            }
        });
        let rules = self.world.level_state.rules();
        let keep_inventory = rules.get_bool("keep_inventory");
        let immediate = rules.get_bool("immediate_respawn");
        let radius = rules.get_int("respawn_radius").unwrap_or(10);
        let destination = self.respawn_destination(connection, radius, !won, first);
        if destination.level != old_level {
            self.in_level(old_level, true, |state| state.leave_level(connection));
            if let Some(player) = self.players.get_mut(&connection) {
                player.set_level(destination.level);
            }
        }
        let keep = if won {
            Keep::All
        } else {
            Keep::Inventory(keep_inventory)
        };
        self.in_level(destination.level, true, |state| {
            state.finish_respawn(connection, &destination, keep, immediate);
        });
        // Paper's `PlayerList.respawn` calls `triggerDimensionChangeTriggers(level)` when
        // the respawn level differs from the death level. The argument is the destination
        // level and the player already is in it, so the old and new dimension keys are both
        // the destination's.
        if destination.level != old_level
            && let Some(name) = destination.level.name()
        {
            self.trigger(
                connection,
                crate::game::advancements::TriggerEvent::ChangedDimension {
                    from: name.to_owned(),
                    to: name.to_owned(),
                },
            );
            self.nether_travel_triggers(connection, name, name);
        }
    }

    /// The respawn of `connection`'s player once the game works on the destination level.
    fn finish_respawn(
        &mut self,
        connection: ConnectionId,
        destination: &Destination,
        keep: Keep,
        immediate: bool,
    ) {
        let op_level = self.op_level_of(connection);
        let tree = self.commands.tree_packet(op_level);
        let Some(player) = self.players.remove(&connection) else {
            return;
        };
        let all = keep == Keep::All;
        let (center, ignored) = holding_player(
            self,
            |s| &mut s.players,
            connection,
            player,
            |s, player| {
                match keep {
                    Keep::Inventory(keep_inventory) => {
                        let keep = keep_inventory || player.is_spectator();
                        player.restore_after_death(keep);
                    }
                    Keep::All => {
                        // Paper reuses the player and `restoreFrom(itself, true)` keeps everything;
                        // only the sent values (`lastSent*`) and the load window start over.
                        player.living.experience.force_sync();
                        player.movement.vitals.health_sync = HealthSync::new();
                        player.movement.restart_load_timer_after_respawn();
                    }
                }
                if destination.missing {
                    // CraftBukkit (SPIGOT-5988): an obstructed respawn point is forgotten.
                    player.living.respawn.set_config(None);
                }
                player.send_respawn_sequence(
                    &s.settings,
                    &s.world,
                    destination,
                    op_level,
                    &tree,
                    immediate,
                    all,
                );
                if !all
                    && s.world.level_state.hardcore()
                    && player.change_game_mode(GameMode::Spectator)
                {
                    // `ServerPlayerGameMode.changeGameModeForPlayer` broadcasts the tab list game
                    // mode to every player, the respawned one included.
                    let update = PlayerInfoUpdate {
                        actions: 1 << player_info_action::UPDATE_GAME_MODE,
                        entries: vec![player.info_entry()],
                    };
                    player.send(&update);
                    s.send_to_everyone_if(&update, |_| true);
                    player.finish_game_mode_change();
                }
                s.tracking.add_player(player, &s.players);
                player.take_moved_chunk();
                let center = player.ticket_chunk();
                // `ChunkMap.skipPlayer`: a spectator generates no chunks while the rule is off.
                let ignored = player.is_spectator()
                    && !s
                        .world
                        .level_state
                        .rules()
                        .get_bool("spectators_generate_chunks");
                (center, ignored)
            },
        );
        // The player's tickets in this level: moved, or new after a change of level.
        self.world
            .chunks
            .add_player_with(connection, center, self.tick_count, ignored);
        self.resend_player_effects(connection);
        if let Some(anchor) = destination.anchor.filter(|_| !all) {
            self.send_deplete_sound(connection, anchor);
        }
        // Paper's player tick right after the respawn packet: `set_health` (the sentinels)
        // and `set_experience`, before the tracker pairs the others again (S9).
        self.send_health(connection);
        self.sync_experience(connection);
    }

    /// `PrepareSpawnTask`'s first position for a player without a stored one
    /// (`PlayerSpawnFinder.findSpawn` with Paper's MC-302446 change): the first candidate of
    /// the coprime walk over the `(2r + 1)²` columns around the world spawn (`r` is
    /// `respawn_radius`, at most the distance to the border and at least 1 next to it), from
    /// a fresh random start, standing on its surface when a player fits there.
    ///
    /// Plank runs the search only in a debug level, whose blocks are fixed whatever is stored
    /// or loaded, so the first candidate always lands on the barrier floor or the grid above
    /// it. Elsewhere vanilla loads the candidate chunks before the player joins; Plank does
    /// not delay joins for chunk loads yet, so the player stays at the spawn block's bottom
    /// centre (a known difference). A default game mode that skips the walk (adventure in
    /// both versions, spectator since 26.4) stays there too.
    pub(in crate::game) fn search_new_player_spawn(
        &mut self,
        spawn: &mut super::super::player_data::PlayerSpawn,
    ) {
        let Some(world) = self.level_world(spawn.level) else {
            return;
        };
        let Some(blocks) = world.debug_blocks() else {
            return;
        };
        if self.spawn_walk() != SpawnWalk::Walk {
            return;
        }
        let (min_y, height) = (world.dimension().min_y, world.dimension().height);
        let border = world.border();
        let suggestion = self.world.level_state.spawn().pos;
        let raw_radius = self
            .world
            .level_state
            .rules()
            .get_int("respawn_radius")
            .unwrap_or(10);
        // The radius cut to the floored distance to the world border.
        let radius = spawn_radius_for_border(
            raw_radius,
            border.distance_to_border(f64::from(suggestion.x), f64::from(suggestion.z)),
        );
        let side = i64::from(radius) * 2 + 1;
        let area = i32::try_from(side * side).unwrap_or(i32::MAX);
        let offset = self.block_changes.context.random.next_int_bounded(area);
        let side = i32::try_from(side).unwrap_or(i32::MAX);
        let column_x = suggestion.x + offset % side - radius;
        let column_z = suggestion.z + offset / side - radius;
        let mut column = plank_game::world::memory::MemoryWorld::new();
        for y in min_y..min_y + height {
            let state = blocks(column_x, y, column_z);
            if state != 0 {
                column.put(BlockPos::new(column_x, y, column_z), state);
            }
        }
        if let Some(feet) =
            plank_game::living::respawn::spawn_candidate(&column, column_x, column_z)
        {
            spawn.pos = feet;
        }
    }

    /// The op level of the player on `connection`.
    fn op_level_of(&self, connection: ConnectionId) -> u8 {
        self.players
            .get(&connection)
            .map_or(0, |player| self.op_level(player.uuid()))
    }

    /// How a world-spawn respawn finds its position here (`PlayerSpawnFinder.findSpawn` on
    /// the default game type: adventure skips the walk in both versions, spectator since
    /// 26.4).
    pub(super) fn spawn_walk(&self) -> SpawnWalk {
        match self.settings.game_mode {
            GameMode::Adventure => SpawnWalk::Fixup,
            GameMode::Spectator
                if plank_data::game_data::current() == plank_data::GameVersion::V26_4 =>
            {
                SpawnWalk::Centre
            }
            _ => SpawnWalk::Walk,
        }
    }

    /// The respawn level and position of `connection`'s player (consuming an anchor charge):
    /// see the module documentation. Runs while no player is parked. `first` is the world
    /// spawn walk's start when the respawn waited for its chunks (`respawn_hold`); otherwise
    /// a fresh one is drawn.
    fn respawn_destination(
        &mut self,
        connection: ConnectionId,
        radius: i32,
        use_charge: bool,
        first: Option<i32>,
    ) -> Destination {
        let data = self
            .players
            .get(&connection)
            .map_or_else(Default::default, |player| player.living.respawn.clone());
        let config_level = data
            .config
            .and_then(|_| LevelId::from_name(data.config_dimension()))
            .filter(|level| self.has_level(*level));
        let mut missing = false;
        if let (Some(level), Some(config)) = (config_level, data.config) {
            let target = self
                .in_level(level, true, |state| {
                    let dimension = state.world.name();
                    let mut world = state.level_blocks();
                    find_respawn_with(&mut world, &data, dimension, use_charge)
                })
                .unwrap_or(RespawnTarget::Missing);
            if let RespawnTarget::Block {
                pos,
                yaw,
                pitch,
                anchor,
            } = target
            {
                return Destination {
                    level,
                    pos,
                    yaw,
                    pitch,
                    missing: false,
                    anchor: anchor.then_some(config.pos),
                };
            }
            missing = true;
        }
        // `MinecraftServer.findRespawnDimension`: the world spawn's level.
        let level = self.spawn_level();
        let spawn = self.world.level_state.spawn();
        let bottom_centre = Vec3::new(
            f64::from(spawn.pos.x) + 0.5,
            f64::from(spawn.pos.y),
            f64::from(spawn.pos.z) + 0.5,
        );
        let pos = match self.spawn_walk() {
            // Spectator default (26.4): the spawn block's bottom centre, nothing read.
            SpawnWalk::Centre => bottom_centre,
            // Adventure default: the height fix-up at the spawn, no walk.
            SpawnWalk::Fixup => self
                .in_level(level, true, |state| {
                    let world = state.level_blocks();
                    fixup_spawn_height(&world, spawn.pos)
                })
                .unwrap_or(bottom_centre),
            SpawnWalk::Walk => self
                .in_level(level, true, |state| {
                    // The radius cut to the floored distance to the world border.
                    let radius = spawn_radius_for_border(
                        radius,
                        state
                            .world
                            .border()
                            .distance_to_border(f64::from(spawn.pos.x), f64::from(spawn.pos.z)),
                    );
                    let side = radius.max(0).saturating_mul(2).saturating_add(1);
                    let count = side.saturating_mul(side).max(1);
                    // `RandomSource.create()`: a fresh, unseeded start.
                    let first = first.unwrap_or_else(|| {
                        state.block_changes.context.random.next_int_bounded(count)
                    });
                    let world = state.level_blocks();
                    world_spawn_position(&world, spawn.pos, radius, |_| first)
                })
                .unwrap_or(bottom_centre),
        };
        Destination {
            level,
            pos,
            yaw: spawn.yaw,
            pitch: spawn.pitch,
            missing,
            anchor: None,
        }
    }

    /// `findRespawnPositionAndUseSpawnBlock(false, DO_NOTHING)` for `connection`'s player (M12
    /// Q2: leaving the end through its portal): the respawn point without consuming an anchor
    /// charge, or the world spawn with the missing-block flag when the point is gone.
    ///
    /// `first` is the walk's start from the journey's wait ([`ServerState::respawn_reads_ready`]),
    /// which must have answered `Go`.
    pub(in crate::game) fn portal_respawn_transition(
        &mut self,
        connection: ConnectionId,
        first: Option<i32>,
    ) -> super::LevelTransition {
        let radius = self
            .world
            .level_state
            .rules()
            .get_int("respawn_radius")
            .unwrap_or(10);
        let destination = self.respawn_destination(connection, radius, false, first);
        let mut transition = super::LevelTransition::new(
            destination.level,
            destination.pos,
            destination.yaw,
            destination.pitch,
        );
        transition.missing_respawn_block = destination.missing;
        transition
    }

    /// `block.respawn_anchor.deplete` at the anchor, to the respawned player only.
    fn send_deplete_sound(&mut self, connection: ConnectionId, anchor: BlockPos) {
        let Some(sound) = synced_or_static_sound("minecraft:block.respawn_anchor.deplete") else {
            return;
        };
        let Some(sound) = SoundEventRef::registry(sound) else {
            return;
        };
        let seed = self.block_changes.next_seed();
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        player.send(&Sound {
            sound,
            source: VarInt(SoundSource::Blocks as i32),
            x: sound_coord(f64::from(anchor.x)),
            y: sound_coord(f64::from(anchor.y)),
            z: sound_coord(f64::from(anchor.z)),
            volume: 1.0,
            pitch: 1.0,
            seed,
        });
    }

    /// A bed or a respawn anchor set `connection`'s spawn at `pos` in the level worked on
    /// (`setRespawnPosition` with the message): not forced, with the player's angles (an
    /// anchor's are 0);
    /// `block.minecraft.set_spawn` when the position changed, and the anchor's set-spawn
    /// sound.
    pub(in crate::game) fn set_respawn_from_block(
        &mut self,
        connection: ConnectionId,
        pos: BlockPos,
        anchor: bool,
    ) {
        let dimension = self.world.name();
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let (yaw, pitch) = if anchor {
            (0.0, 0.0)
        } else {
            (
                wrap_degrees(player.yaw()),
                player.pitch().clamp(-90.0, 90.0),
            )
        };
        let changed = player.living.respawn.set_config_in(
            dimension,
            Some(RespawnConfig {
                pos,
                yaw,
                pitch,
                forced: false,
            }),
        );
        if !changed {
            return;
        }
        player.send(&SystemChat {
            content: TextComponent::translatable("block.minecraft.set_spawn", vec![]),
            overlay: false,
        });
        if anchor
            && let Some(sound) = synced_or_static_sound("minecraft:block.respawn_anchor.set_spawn")
        {
            crate::game::inventory::play_sound_now(
                self,
                sound,
                SoundSource::Blocks,
                [
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y) + 0.5,
                    f64::from(pos.z) + 0.5,
                ],
                1.0,
                1.0,
            );
        }
    }

    /// `RespawnAnchorBlock.useWithoutItem` answers `CONSUME` (no swing) when the player's
    /// spawn is already the anchor in this level: the result of a use whose replies set the
    /// spawn at such an anchor.
    pub(in crate::game) fn anchor_use_result(
        &self,
        connection: ConnectionId,
        outcome: &mut plank_game::interaction::use_on::UseOutcome,
    ) {
        use plank_game::interaction::use_on::{InteractionResult, UseReply};
        let dimension = self.world.name();
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let already = outcome.replies.iter().any(|reply| {
            matches!(reply, UseReply::SetRespawn { pos, anchor: true }
                if player.living.respawn.is_config_at(dimension, *pos))
        });
        if already {
            outcome.result = InteractionResult::Consume;
            outcome
                .replies
                .retain(|reply| !matches!(reply, UseReply::SetRespawn { anchor: true, .. }));
        }
    }

    /// A translatable message to `connection`'s player (`displayClientMessage` when `overlay`).
    pub(in crate::game) fn send_player_message(
        &mut self,
        connection: ConnectionId,
        key: &str,
        args: &[String],
        overlay: bool,
    ) {
        if let Some(player) = self.players.get_mut(&connection) {
            player.send(&SystemChat {
                content: TextComponent::translatable(
                    key,
                    args.iter()
                        .map(|arg| TextComponent::text(arg.clone()))
                        .collect(),
                ),
                overlay,
            });
        }
    }
}

impl Player {
    /// `restoreFrom(old, keepEverything = false)` on the same player: see the module
    /// documentation. `keep` is `keep_inventory` or a spectator.
    fn restore_after_death(&mut self, keep: bool) {
        let old = std::mem::take(&mut self.living);
        let mut living = LivingState::new_player();
        // `resetPlayerState`: the air is the player's own maximum.
        living.max_air = old.max_air;
        living.air = old.max_air;
        let bases: Vec<(&'static str, f64)> = old
            .attributes
            .instances()
            .map(|(name, instance)| (name, instance.base))
            .collect();
        for (name, base) in bases {
            // Paper reuses the player: every instance it had stays (so the full attribute
            // list of the respawn and the observers' pairing list them all).
            living.attributes.touch(name);
            #[allow(clippy::float_cmp, reason = "the base value is copied exactly")]
            let differs = living.attributes.base(name) != base;
            if living.attributes.has_attribute(name) && differs {
                living.attributes.set_base(name, base);
            }
        }
        // Nothing is dirty after the rebuild: the respawn sends the whole list itself.
        living.attributes.take_dirty();
        living.attributes.take_changed();
        living.respawn = old.respawn.clone();
        // `restoreFrom` copies the position where the nether was entered (the
        // `nether_travel` trigger of a later return trip).
        living.entered_nether_position = old.entered_nether_position;
        // It copies the last explosion (its position and cause) and the locator-bar icon too.
        living.current_explosion_impact_pos = old.current_explosion_impact_pos;
        living.current_explosion_cause = old.current_explosion_cause;
        living.waypoint_icon = old.waypoint_icon;
        if keep {
            living.experience = old.experience.clone();
            // `restoreFrom` resets `lastSentExp`: the player tick sends the kept experience
            // again (S11: twice with `keep_inventory`).
            living.experience.force_sync();
        } else {
            living.experience.seed = old.experience.seed;
            let items = &mut self.inventory.items;
            for index in INVENTORY_SLOTS {
                items.set_stack(index, ItemStack::EMPTY);
            }
            // Paper reuses the player: the selected hotbar slot stays.
        }
        living.health = living.max_health();
        self.living = living;
        self.saved_dead = false;
        let vitals = &mut self.movement.vitals;
        // Paper reuses the entity: a pending motion sync (the killing hurt's) survives and
        // sends the reset motion, zero (`reset`: SPIGOT-6948).
        let hurt_marked = vitals.body.hurt_marked;
        vitals.body = PlayerBody::new_player();
        vitals.body.motion = Vec3::new(0.0, 0.0, 0.0);
        vitals.body.hurt_marked = hurt_marked;
        vitals.health_sync = HealthSync::new();
        vitals.movements.clear();
        vitals.fall_moves.clear();
        self.movement.restart_load_timer_after_respawn();
    }

    /// The respawn packets of S9 (see the module documentation), with the teleport to
    /// `destination`; `keep_all` after the end credits.
    #[allow(clippy::too_many_arguments, reason = "the respawn's fixed inputs")]
    fn send_respawn_sequence(
        &mut self,
        settings: &ServerSettings,
        world: &World,
        destination: &Destination,
        op_level: u8,
        commands: &bytes::Bytes,
        immediate: bool,
        keep_all: bool,
    ) {
        let level = &world.level_state;
        self.send_abilities();
        if let Some(packet) = max_health_snapshot(self) {
            self.send(&packet);
        }
        if destination.missing {
            self.send(&GameEvent {
                event: NO_RESPAWN_BLOCK_AVAILABLE,
                param: 0.0,
            });
        }
        let spawn = self.spawn_info(world);
        self.send(&Respawn {
            spawn,
            // `KEEP_ATTRIBUTE_MODIFIERS` after the end credits (M12 Q3).
            data_to_keep: u8::from(keep_all),
        });
        self.teleport_to(destination.pos, destination.yaw, destination.pitch);
        self.send(&level.spawn_packet());
        self.send(&ChangeDifficulty {
            difficulty: VarInt(i32::from(level.difficulty().id())),
            locked: level.difficulty_locked(),
        });
        let experience = &self.living.experience;
        let packet = SetExperience {
            progress: experience.progress,
            level: VarInt(experience.level),
            total: VarInt(experience.total),
        };
        self.send(&packet);
        self.send_post_effects();
        // `PlayerList.sendLevelInfo` (Paper's: the view distances and the player weather).
        self.send_level_info(settings, world);
        self.send(&EntityEvent {
            entity_id: self.entity_id,
            event: entity_event::permission_level(op_level),
        });
        // The client dropped every chunk: the view starts over around the new position.
        let view = self.view_for(settings, chunk_of(self.pos));
        self.chunks = ChunkTracker::new(view);
        self.send(&SetChunkCacheCenter {
            x: VarInt(view.center.x),
            z: VarInt(view.center.z),
        });
        self.send_all_player_info();
        self.send(&SetHeldSlot {
            slot: VarInt(i32::from(self.inventory.items.selected())),
        });
        let reduced = level.rules().get_bool("reduced_debug_info");
        self.send(&EntityEvent {
            entity_id: self.entity_id,
            event: if reduced {
                REDUCED_DEBUG_INFO_ON
            } else {
                REDUCED_DEBUG_INFO_OFF
            },
        });
        self.send(&GameEvent {
            event: game_event::IMMEDIATE_RESPAWN,
            param: if immediate { 1.0 } else { 0.0 },
        });
        self.send_abilities();
        if !commands.is_empty() {
            self.send_bytes(commands);
        }
    }

    /// `initInventoryMenu`, `setHealth(getHealth())` (Paper's second lone snapshot), then the
    /// head of Paper's `sendAllPlayerInfo`: the menu again, every attribute (the maximum
    /// health as its scaled snapshot) and every synched data value.
    fn send_all_player_info(&mut self) {
        self.send_inventory_menu();
        if let Some(packet) = max_health_snapshot(self) {
            self.send(&packet);
        }
        self.send_inventory_menu();
        self.send(&UpdateAttributes {
            entity_id: VarInt(self.entity_id),
            attributes: self.all_attributes(),
        });
        self.send(&SetEntityData {
            entity_id: VarInt(self.entity_id),
            items: self.all_entity_data(),
        });
    }

    /// Paper's full `update_attributes` of a respawn: every created syncable instance with
    /// its modifiers, the maximum health replaced by its scaled snapshot (`base` = the
    /// current maximum, no modifiers; `injectScaledMaxHealth` forced), which is there also
    /// when the player has no such instance yet.
    pub(super) fn all_attributes(&self) -> Vec<AttributeSnapshot> {
        let attributes = &self.living.attributes;
        let scaled = attribute_registry_id(names::MAX_HEALTH).map(|id| AttributeSnapshot {
            attribute: VarInt(id),
            base: attributes.value(names::MAX_HEALTH),
            modifiers: Vec::new(),
        });
        let created = attributes
            .syncable_instances()
            .into_iter()
            .filter(|(name, _)| *name != names::MAX_HEALTH)
            .filter_map(|(name, instance)| {
                Some(AttributeSnapshot {
                    attribute: VarInt(attribute_registry_id(name)?),
                    base: instance.base,
                    modifiers: instance
                        .modifiers
                        .iter()
                        .filter_map(|(modifier, _)| {
                            Some(AttributeModifier {
                                id: Identifier::parse(&modifier.id).ok()?,
                                amount: modifier.amount,
                                operation: VarInt(modifier.operation.id()),
                            })
                        })
                        .collect(),
                })
            });
        let mut all: Vec<AttributeSnapshot> = created.chain(scaled).collect();
        all.sort_by_key(|snapshot| snapshot.attribute.0);
        all
    }

    /// Paper's `refreshEntityData`: every synched data value of the respawned player
    /// (`packAll`, defaults included), in index order.
    pub(super) fn all_entity_data(&self) -> Vec<EntityDataItem> {
        let living = self.living_data();
        let flags = (u8::from(living.on_fire) * SHARED_FLAG_ON_FIRE)
            | (u8::from(living.invisible) * SHARED_FLAG_INVISIBLE)
            | (u8::from(living.glowing) * SHARED_FLAG_GLOWING);
        let effects = self.living.effects.data();
        let particles = effects
            .particles
            .iter()
            .copied()
            .map(crate::game::commands::builtin::effect::particle_option)
            .collect();
        let values = [
            EntityDataValue::Byte(flags),
            EntityDataValue::Int(living.air),
            EntityDataValue::OptionalComponent(self.flags.custom_name.clone()),
            EntityDataValue::Boolean(self.flags.custom_name_visible),
            EntityDataValue::Boolean(self.flags.silent),
            EntityDataValue::Boolean(self.flags.no_gravity),
            EntityDataValue::Pose(pose::STANDING),
            EntityDataValue::Int(living.ticks_frozen),
            EntityDataValue::Byte(0),
            EntityDataValue::Float(living.health),
            EntityDataValue::Particles(particles),
            EntityDataValue::Boolean(effects.ambient),
            EntityDataValue::Int(0),
            EntityDataValue::Int(0),
            EntityDataValue::OptionalBlockPos(None),
            EntityDataValue::humanoid_arm(self.main_hand()),
            EntityDataValue::Byte(self.skin_parts()),
            EntityDataValue::Float(living.absorption),
            EntityDataValue::Int(0),
            EntityDataValue::OptionalUnsignedInt(None),
            EntityDataValue::OptionalUnsignedInt(None),
        ];
        values
            .into_iter()
            .zip(0u8..)
            .map(|(value, index)| EntityDataItem { index, value })
            .collect()
    }

    /// `createCommonSpawnInfo` for the level `world`, with the last death location.
    pub(super) fn spawn_info(&self, world: &World) -> SpawnInfo {
        let level = &world.level_state;
        let dimension_type = synced_registry("minecraft:dimension_type")
            .and_then(|r| r.id_of(world.dimension().name))
            .unwrap_or_default();
        let last_death_location =
            self.living
                .respawn
                .last_death_location()
                .and_then(|(dimension, pos)| {
                    Identifier::parse(&dimension)
                        .ok()
                        .map(|dimension| GlobalPos { dimension, pos })
                });
        SpawnInfo {
            dimension_type: VarInt(i32::try_from(dimension_type).unwrap_or_default()),
            dimension: id(world.name()),
            hashed_seed: super::hashed_seed(level.seed()),
            game_mode: VarInt(i32::from(self.game_mode.id())),
            previous_game_mode: play::OptionalGameMode(self.previous_game_mode.map(GameMode::id)),
            is_debug: world.is_debug(),
            is_flat: world.generator().is_flat(),
            last_death_location,
            portal_cooldown: VarInt(self.portal_cooldown),
            sea_level: VarInt(world.generator().sea_level()),
        }
    }
}

/// Shared flags bit of burning (`Entity.FLAG_ONFIRE` = 0).
const SHARED_FLAG_ON_FIRE: u8 = 1;
/// Shared flags bit of invisibility (bit 5).
const SHARED_FLAG_INVISIBLE: u8 = 1 << 5;
/// Shared flags bit of glowing (bit 6).
const SHARED_FLAG_GLOWING: u8 = 1 << 6;

/// The `minecraft:attribute` registry id of `name`.
fn attribute_registry_id(name: &str) -> Option<i32> {
    static_registry("minecraft:attribute")
        .and_then(|registry| registry.id_of(name))
        .and_then(|id| i32::try_from(id).ok())
}

/// `Mth.wrapDegrees`.
fn wrap_degrees(degrees: f32) -> f32 {
    crate::game::commands::arguments::wrap_degrees(degrees)
}

/// The `minecraft:sound_event` id of `name`.
fn synced_or_static_sound(name: &str) -> Option<u32> {
    plank_data::registry::static_registry("minecraft:sound_event")?.id_of(name)
}
