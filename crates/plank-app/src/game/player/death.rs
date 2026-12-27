//! Player death (M10 design D31, S9, S11, S14, S21): `ServerPlayer.die` in Paper's order and
//! the dead body's removal.
//!
//! The damage pipeline raises [`LivingEvent::Died`](plank_game::living::LivingEvent) after
//! the killing hurt's `damage_event` (the totem was already tried there); the living events'
//! dispatch calls [`ServerState::player_died_from`], which runs, in one burst:
//!
//! 0. the `entity_die` game event at the player (Paper moves it below its death-event
//!    cancellation check, Plank's `ask_death`);
//! 1. the death sound `entity.player.death` to the other players near the body (not to the
//!    dead player; none for Paper's `silentDeath`);
//! 2. unless `keep_inventory` (or for a spectator): every inventory stack in slot order (the
//!    36 slots, the armor from the feet up, the off hand, then the body and saddle slots),
//!    Curse of Vanishing destroyed
//!    instead, each preceded by the dead player's main-hand `swing_animation` to the trackers
//!    and thrown at random from the eyes − 0.3 with a vertical speed of 0.2 and pickup delay 40
//!    (Paper drops the death loot inside its death event, before the container closes);
//! 3. the open container's `container_close` (Paper's `closeContainer(DEATH)`, after the
//!    death loot): the dead player is not alive, so the carried stack and the menu's inputs
//!    drop at the death spot instead of going back into the inventory — with or without
//!    `keep_inventory` — as do window 0's carried stack and 2x2 grid;
//! 4. `player_combat_kill` to the dead player with the death message from the combat tracker
//!    (empty without `show_death_messages`), then the message as system chat to everyone
//!    (teamless, D4) when shown;
//! 5. the experience: `min(7 × level, 100)` points as orbs at the feet unless `keep_inventory`
//!    or spectator (XP's [`orb::award`]); then, for a wither's kill credit, its wither rose;
//! 6. fire and frozen ticks cleared, entity event 3 to the trackers and the player, the
//!    combat tracker's death recheck (`player_combat_end`), `LastDeathLocation`, and the client
//!    marked unloaded until the respawn (`markClientUnloadedAfterDeath`).
//!
//! The next ticks need nothing from here: the cleared slots, the empty equipment, the health
//! data and `set_health 0` follow from the inventory, tracker and living ticks.
//!
//! The body ([`ServerState::remove_dead_body`]): when the living tick's death time reaches 20
//! (or at once at a respawn before that, without the event), entity event 60 goes to the
//! trackers and the player, the effects' `onMobRemoved` run (weaving's cobwebs with level
//! event 3018) and every effect is removed (`remove_mob_effect`), then the dead player gets
//! `remove_entities` for every entity it sees and its viewers get its own. It stays out of
//! every tracker until the respawn.

use bytes::Bytes;
use plank_game::attribute::definitions::names;
use plank_game::entity::item::player_drop;
use plank_game::entity::orb;
use plank_game::hooks::{self, Observed, PlayerRef};
use plank_game::living::combat_tracker::CombatTracker;
use plank_game::living::damage::{DamageSource, secondary_hurt_sound};
use plank_game::living::death_message::death_message;
use plank_game::living::effects::{self, Body};
use plank_game::scoreboard::Scoreboard;
use plank_game::stat::{StatKey, custom};
use plank_ports::ConnectionId;
use plank_protocol::packets::play::command::EntityEvent;
use plank_protocol::packets::play::{PlayerCombatEnd, PlayerCombatKill, SystemChat};
use plank_protocol::types::VarInt;
use plank_protocol::{Encode, Packet, encode_packet};
use plank_types::{BlockPos, GameMode, TextComponent, log_line};
use tracing::info;

use super::super::ServerState;
use super::{Player, QueuedLevelWork};

/// Entity event 3 (`LivingEntity` death).
const DEATH_EVENT: i8 = 3;
/// Entity event 60 (the death smoke when the body is removed).
const POOF_EVENT: i8 = 60;
/// The inventory indices a death drops, in Paper's order (`getContents`: the 36 slots, the
/// armor from the feet up, the off hand, the body slot and the saddle slot —
/// `Inventory.dropAll` over the whole equipment).
const DROPPED_SLOTS: std::ops::RangeInclusive<usize> = 0..=42;
/// The eye height of a standing player: the float 1.62 widened (Paper's drop height).
const STANDING_EYE_HEIGHT: f64 = 1.620_000_004_768_371_6;
/// The eye height of a crouching player: the float 1.27 widened.
const CROUCHING_EYE_HEIGHT: f64 = 1.269_999_980_926_513_7;
/// A player's bounding-box height (weaving's cobweb area).
const PLAYER_HEIGHT: f64 = 1.8;
/// The cap of the experience a death drops (`Player.getBaseExperienceReward`).
const MAX_DEATH_EXPERIENCE: i32 = 100;

impl Player {
    /// The dead body was removed (`isRemoved` of a dead player), the player watches the end
    /// credits (M12 Q3), or its exit from the end waits for chunks
    /// (`player::respawn_hold`): out of every tracker until it is placed again, and no living
    /// tick runs.
    pub(in crate::game) fn body_removed(&self) -> bool {
        (self.living.dead && self.living.death_time >= 20)
            || self.won_game
            || self.awaiting_exit.is_some()
    }

    /// `isDeadOrDying`.
    pub(in crate::game) fn is_dead(&self) -> bool {
        self.living.is_dead_or_dying()
    }
}

/// The experience a death drops: `min(7 × level, 100)`, none with `keep_inventory` or for a
/// spectator.
pub(in crate::game) fn death_experience(level: i32, keep_inventory: bool, spectator: bool) -> i32 {
    if keep_inventory || spectator {
        0
    } else {
        level.saturating_mul(7).min(MAX_DEATH_EXPERIENCE)
    }
}

/// A player's kill of another player, taken at the death for `awardKillScore`.
#[derive(Debug, Clone)]
pub(in crate::game) struct PlayerKill {
    pub(in crate::game) killer: ConnectionId,
    victim_name: String,
    trigger: crate::game::advancements::TriggerEvent,
}

impl ServerState {
    /// `ServerPlayer.die(source)` for `connection`.
    #[allow(
        dead_code,
        reason = "M10 seam: the living events call `player_died_from` with the silent flag"
    )]
    pub(in crate::game) fn player_died(&mut self, connection: ConnectionId, source: &DamageSource) {
        self.player_died_from(connection, source, false);
    }

    /// `ServerPlayer.die(source)` for `connection`, without the death sound when `silent`
    /// (Paper's `silentDeath`); see the module documentation.
    #[allow(clippy::too_many_lines, reason = "vanilla's die order in one place")]
    pub(in crate::game) fn player_died_from(
        &mut self,
        connection: ConnectionId,
        source: &DamageSource,
        silent: bool,
    ) {
        let rules = self.world.level_state.rules();
        let keep_inventory = rules.get_bool("keep_inventory");
        let show_messages = rules.get_bool("show_death_messages");
        let game_time = self.world.level_state.game_time();
        // `ServerPlayer.die` reads `getKillCredit()`, not the final damage source (a lava
        // death after a hit). While the player memory lasts it names that player, or nobody
        // once they left; otherwise `lastHurtByMob`. Either is looked up in every level.
        let killer = self
            .players
            .get(&connection)
            .and_then(|player| match player.living.kill_credit_at(game_time) {
                Some(id) => Some(plank_game::entity::EntityRef::Player(id)),
                None => player
                    .living
                    .last_hurt_by_mob
                    .filter(|(_, stamp)| game_time - stamp <= 100)
                    .map(|(entity, _)| entity),
            })
            // `getKillCredit` holds the entity itself: one that left while the killing hurt
            // was queued still counts.
            .filter(|entity| {
                self.is_loaded_anywhere(*entity)
                    || self
                        .block_changes
                        .context
                        .events
                        .entities
                        .departed(entity.id())
                        .is_some()
            });
        let killer_type = killer.and_then(|entity| self.entity_type_name(entity));
        let killer_id = killer.map(plank_game::entity::EntityRef::id);
        // The killing blow was recorded without the players of other levels.
        let away_killer = match killer {
            Some(plank_game::entity::EntityRef::Player(id)) => self
                .levels
                .away
                .values()
                .find(|player| player.entity_id() == id)
                .map(|player| crate::game::chat::display_name(player.name(), player.uuid())),
            _ => None,
        };
        // Paper records the death location where the player sits, not where it gets off.
        let died_at = self.players.get(&connection).map(Player::pos);
        // M11d SK-R3: a dying player leaves its vehicle first.
        crate::game::riding::dismount_now(self, connection);
        {
            let Some(player) = self.players.get_mut(&connection) else {
                return;
            };
            if player.living.dead {
                return;
            }
            player.living.dead = true;
            // `ServerPlayer.die` resets TIME_SINCE_REST.
            player.rest.reset();
        }
        if let Some(uuid) = self.players.get(&connection).map(Player::uuid) {
            self.leash_holder_gone(uuid);
        }
        self.reset_stat(connection, StatKey::custom(custom::TIME_SINCE_REST));
        self.reset_stat(connection, StatKey::custom(custom::TIME_SINCE_DEATH));
        self.award_stat(connection, StatKey::custom(custom::DEATHS), 1);
        if let Some(killer) = &killer_type {
            self.award_stat(
                connection,
                StatKey::new(plank_game::stat::StatKind::KilledBy, killer.clone()),
                1,
            );
        }
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let spectator = player.game_mode() == GameMode::Spectator;
        // Paper's death event reads the maximum health through `getAttribute`, which creates
        // the instance when the player has none yet: new, it goes out with the next tracker
        // pass, to the player and its viewers. Saved with the player, it exists from then on.
        player.living.attributes.touch(names::MAX_HEALTH);
        let pos = player.pos();
        let board = &self.scoreboard.board;
        let victim =
            crate::game::scoreboard::player_display_name(board, player.name(), player.uuid());
        if let Some(name) = away_killer
            && let Some(blow) = player.living.combat.entries.last_mut()
        {
            blow.kill_credit.get_or_insert(name);
        }
        let message = crate::game::chat::event_form(death_message(
            &in_team_formats(board, &player.living.combat),
            victim,
        ));
        let experience =
            death_experience(player.living.experience.level, keep_inventory, spectator);
        let who = PlayerRef {
            entity_id: player.entity_id(),
            uuid: player.uuid().as_u128(),
        };
        let (message, drops, experience) = self.ask_death(
            who,
            source,
            message,
            keep_inventory || spectator,
            experience,
        );
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        // Paper's `keepLevel`: the rule or a spectator, whatever the death event answers about
        // the inventory. The respawn goes by these two, not by the rule as it is then.
        player.keep_level = keep_inventory || spectator;
        player.inventory_dropped = drops;
        // `ServerPlayer.die`'s `entity_die` at the player, itself the source: Paper
        // moves it below its (cancellable) death event, which is Plank's `ask_death`.
        {
            use plank_game::world::BlockWorld as _;

            let mut world = self.level_blocks();
            world.post_game_event(
                plank_game::world::game_event::GameEvent::ENTITY_DIE,
                pos,
                &plank_game::world::game_event::GameEventContext::of(
                    plank_game::entity::EntityRef::Player(who.entity_id),
                ),
            );
        }
        // 1. The death sound, to the others only. A player's voice pitch is fixed at one
        // (`Player.getVoicePitch`, no draw).
        if !silent && let Some(sound) = sound_id("minecraft:entity.player.death") {
            self.send_sound_near(Some(connection), sound, pos, 1.0, 1.0);
            if let Some(sound) = secondary_hurt_sound(source) {
                self.send_sound_near(None, sound, pos, 1.0, 1.0);
            }
        }
        // 2. The inventory (`dropEquipment`): Paper drops the death loot before it
        // closes the container, so the drops' spawns reach the viewers first.
        if drops {
            self.drop_inventory_on_death(connection);
        }
        // 3. The open container (`closeContainer` at 0 health drops its contents).
        self.close_container_on_death(connection);
        // 4. The death message.
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let message = message.filter(|_| show_messages);
        let victim_name = player.name().to_owned();
        player.send(&PlayerCombatKill {
            player_id: VarInt(player.entity_id()),
            message: message.clone().unwrap_or_else(|| TextComponent::text("")),
        });
        if let Some(message) = message {
            // M12: to every player of every level, as vanilla's player list does, minus those
            // a team's death-message visibility hides it from.
            let rules = plank_game::scoreboard::TeamRules::from_scoreboard(&self.scoreboard.board);
            // `broadcastSystemMessage` logs the line. A team that limits the message sends
            // it to the players directly, past the console: exactly the cases in which the
            // victim gets no chat copy.
            if rules.death_message_visible(&victim_name, &victim_name) {
                info!(
                    "System chat: {}",
                    log_line(&crate::game::commands::render_english(&message))
                );
            }
            self.send_to_everyone_if(
                &SystemChat {
                    content: message,
                    overlay: false,
                },
                |viewer| rules.death_message_visible(viewer.name(), &victim_name),
            );
        }
        self.release_shoulders(connection);
        // M11c1 ZF: `tellNeutralMobsThatIDied` with `forgive_dead_players`.
        plank_game::entity::mob::anger::tell_player_died(&mut self.level_blocks(), who.uuid, pos);
        // 5. The experience orbs.
        let points = experience;
        if points > 0 {
            {
                let mut world = self.level_blocks();
                orb::award(&mut world, pos, points);
            }
            self.drain_entity_events();
        }
        // `ServerPlayer.die`: a wither with the kill credit leaves its rose.
        if killer_type.as_deref() == Some("minecraft:wither") {
            plank_game::entity::mob::death::create_wither_rose(
                &mut self.level_blocks(),
                who.entity_id,
                pos,
            );
            self.drain_entity_events();
        }
        // Paper's `die`: a dead spectator watches nothing.
        self.reset_camera(connection);
        // 6. Fire, frozen ticks, entity event 3, the combat recheck, the death location.
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        player.living.fire_ticks = 0;
        player.living.ticks_frozen = 0;
        // Paper's next tick of the dead player removes the slowdown of the frozen ticks.
        player.living.attributes.remove_modifier(
            names::MOVEMENT_SPEED,
            plank_game::living::tick::POWDER_SNOW_MODIFIER_ID,
        );
        let entity_id = player.entity_id();
        if let Some(bytes) = encode(&EntityEvent {
            entity_id,
            event: DEATH_EVENT,
        }) {
            self.tracking
                .send_to_player_viewers_and_self(connection, &bytes, &mut self.players);
        }
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        if let Some(duration) = player.living.combat.recheck_status_alive(game_time, false) {
            player.send(&PlayerCombatEnd {
                duration: VarInt(duration),
            });
        }
        let died_at = died_at.unwrap_or(pos);
        #[allow(clippy::cast_possible_truncation, reason = "Java's floor to int")]
        let block = BlockPos::new(
            died_at.x.floor() as i32,
            died_at.y.floor() as i32,
            died_at.z.floor() as i32,
        );
        // M12: the death location is in the player's level.
        let dimension = player.level().name().unwrap_or(self.world.name());
        player.living.respawn.set_last_death_in(dimension, block);
        player.last_death = Some((dimension.to_owned(), [block.x, block.y, block.z]));
        player.movement.mark_unloaded_after_death();
        player.loaded = false;
        let scope = self.hook_scope();
        self.ports.hooks.tell(scope, || Observed::Died(who));
        // `ServerPlayer.die`: the victim's `deathCount` criteria, before the killer's part.
        self.increment_criteria_score("deathCount", &victim_name);
        // The victim's `entity_killed_player`, and the killer's kill credit when it is a
        // player (`awardKillScore`).
        if let Some(killer) = killer_type {
            self.trigger(
                connection,
                crate::game::advancements::TriggerEvent::KilledByEntity(killer.clone()),
            );
            let killer_connection = killer_id.and_then(|id| self.connection_in_any_level(id));
            if let Some(killer_connection) = killer_connection
                && killer_connection != connection
            {
                let direct_entity_type = source
                    .direct
                    .and_then(|entity| self.entity_type_name(entity));
                let source_entity_type = source
                    .causing
                    .and_then(|entity| self.entity_type_name(entity));
                let kill = PlayerKill {
                    killer: killer_connection,
                    victim_name,
                    trigger: crate::game::advancements::TriggerEvent::KilledEntity {
                        entity_type: "minecraft:player".to_owned(),
                        entity_fact: None,
                        killing_blow: Some(source.kind.clone()),
                        direct_entity_type,
                        source_entity_type,
                        is_direct: source.causing == source.direct,
                        weapon: None,
                    },
                };
                // A killer in another level is credited once that level can be worked on.
                if self.is_parked(killer_connection) {
                    self.queue_level_work(QueuedLevelWork::PlayerKill(Box::new(kill)));
                } else {
                    self.award_player_kill(kill);
                }
            }
        }
    }

    /// `awardKillScore` of a player who killed a player: the trigger, the statistic and the
    /// scoreboard criteria.
    pub(in crate::game) fn award_player_kill(&mut self, kill: PlayerKill) {
        let PlayerKill {
            killer,
            victim_name,
            trigger,
        } = kill;
        self.trigger(killer, trigger);
        self.award_stat(killer, StatKey::custom(custom::PLAYER_KILLS), 1);
        // `ServerPlayer.awardKillScore`'s criteria: total and player kills for the killer, the
        // team-kill counts by the victim's and the killer's team colors.
        let Some(killer_name) = self.players.get(&killer).map(|p| p.name().to_owned()) else {
            return;
        };
        self.increment_criteria_score("totalKillCount", &killer_name);
        self.increment_criteria_score("playerKillCount", &killer_name);
        if let Some(color) = self
            .scoreboard
            .board
            .player_team(&victim_name)
            .and_then(|team| team.color)
        {
            self.increment_criteria_score(&format!("teamkill.{}", color.name()), &killer_name);
        }
        if let Some(color) = self
            .scoreboard
            .board
            .player_team(&killer_name)
            .and_then(|team| team.color)
        {
            self.increment_criteria_score(&format!("killedByTeam.{}", color.name()), &victim_name);
        }
    }

    /// ADR 0022: `player.death`, where Paper fires `PlayerDeathEvent` (before any of the death
    /// runs; not cancellable, so a cancel is ignored). Returns the message to show (`None`:
    /// none), whether the inventory drops, and the experience points.
    fn ask_death(
        &self,
        who: PlayerRef,
        source: &DamageSource,
        message: TextComponent,
        keep_inventory: bool,
        experience: i32,
    ) -> (Option<TextComponent>, bool, i32) {
        let scope = self.hook_scope();
        let change = self
            .ports
            .hooks
            .ask(|hooks| {
                let event = hooks::Death {
                    player: who,
                    cause: source.kind.clone(),
                    message: message.clone(),
                    keep_inventory,
                    experience,
                };
                hooks.death(scope, &event)
            })
            .modification();
        match change {
            None => (Some(message), !keep_inventory, experience),
            // A replaced message goes back through the event too.
            Some(change) => (
                change.message.map(crate::game::chat::event_form),
                !change.keep_inventory,
                change.experience,
            ),
        }
    }

    /// `destroyVanishingCursedItems` then `Inventory.dropAll` in Paper's order (see the module
    /// documentation).
    fn drop_inventory_on_death(&mut self, connection: ConnectionId) {
        let crouching = self.tracking.is_crouching(connection);
        for index in DROPPED_SLOTS {
            let Some(player) = self.players.get_mut(&connection) else {
                return;
            };
            let items = &mut player.inventory_mut().items;
            let Some(stack) = items.stack(index) else {
                continue;
            };
            if stack.is_empty() {
                continue;
            }
            items.set_stack(index, plank_items::ItemStack::EMPTY);
            if plank_game::enchant::prevents_equipment_drop(&stack) {
                continue;
            }
            let pos = player.pos();
            let eye = if crouching {
                CROUCHING_EYE_HEIGHT
            } else {
                STANDING_EYE_HEIGHT
            };
            let look = (player.yaw(), player.pitch());
            self.tracking.swing_main_hand(connection, &mut self.players);
            let spawn = player_drop(
                [pos.x, pos.y, pos.z],
                pos.y + eye,
                look,
                true,
                None,
                &mut self.block_changes.context.entity_random,
            );
            self.spawn_item(stack, &spawn);
        }
    }

    /// `closeContainer` at a death: `container_close` for an open container menu, its
    /// `removed`, and the container's `stopOpen`. Paper's `dropOrPlaceInInventory` drops
    /// because the player is not alive, never places back — so the carried stack and every
    /// input the menu returns drop at the death spot, with or without `keep_inventory`
    /// (returning them to the inventory would keep them when the inventory is kept, and
    /// lose them to the respawn's clear otherwise). With no container open, window 0 closes
    /// the same way: its carried stack and 2x2 grid drop, as its `removed` did when the
    /// dead player was removed.
    fn close_container_on_death(&mut self, connection: ConnectionId) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let mut menu_state = crate::game::inventory::player_state(player);
        menu_state.present = false;
        let open = player.inventory().menus.open_menu().is_some();
        let mut out = plank_game::menu::MenuOutput::default();
        crate::game::containers::with_menus(self, connection, |menus, items, external, _| {
            if open {
                menus.close_open(items, external, &menu_state, &mut out);
            } else {
                menus.close(items, external, &menu_state, &mut out);
            }
        });
        crate::game::inventory::deliver_now(self, connection, out);
        crate::game::containers::menu_closed(self, connection);
    }

    /// The dead body of `connection` is removed (see the module documentation); `poof` sends
    /// entity event 60 first (the 20-tick removal; a respawn before it removes the body
    /// without it).
    pub(in crate::game) fn remove_dead_body(&mut self, connection: ConnectionId, poof: bool) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let (entity_id, feet) = (player.entity_id(), player.pos());
        if poof
            && let Some(bytes) = encode(&EntityEvent {
                entity_id,
                event: POOF_EVENT,
            })
        {
            self.tracking
                .send_to_player_viewers_and_self(connection, &bytes, &mut self.players);
        }
        let facts = self.player_facts();
        let body = Body {
            feet,
            height: PLAYER_HEIGHT,
            player: true,
        };
        let outcome = self.with_player_living(connection, &facts, |state, _, ctx| {
            effects::on_body_removed(state, ctx, body);
        });
        // Weaving's level events go out with the removal, before the effect removals.
        self.prepare_world_outbox();
        let spawns = super::super::broadcast::dispatch_events(
            &mut self.block_changes,
            &mut self.players,
            self.world.level,
            false,
            i32::from(self.settings.view_distance) * 16,
        );
        self.spawn_from_events(spawns);
        if let Some(((), events)) = outcome {
            self.apply_living_events(connection, events);
        }
        self.tracking
            .remove_dead_player(connection, &mut self.players);
        if let Some(player) = self.players.get_mut(&connection) {
            // `isRemoved` from here on (see `Player::body_removed`).
            player.living.dead = true;
            player.living.death_time = player.living.death_time.max(20);
        }
    }
}

/// The fight with every name in its team's format: a death message shows the display names
/// as they are at the death.
fn in_team_formats(board: &Scoreboard, fight: &CombatTracker) -> CombatTracker {
    let format = |name: &mut TextComponent| {
        *name = crate::game::scoreboard::in_team_format(board, name);
    };
    let mut fight = fight.clone();
    for entry in &mut fight.entries {
        for entity in [&mut entry.causing, &mut entry.direct]
            .into_iter()
            .flatten()
        {
            format(&mut entity.name);
        }
        if let Some(killer) = &mut entry.kill_credit {
            format(killer);
        }
    }
    fight
}

/// The `minecraft:sound_event` id of `name`.
fn sound_id(name: &str) -> Option<u32> {
    plank_data::registry::static_registry("minecraft:sound_event")?.id_of(name)
}

fn encode<P: Packet + Encode>(packet: &P) -> Option<Bytes> {
    encode_packet(packet).ok().map(Bytes::from)
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use plank_game::entity::EntityKind;
    use plank_ports::{JoinRequest, NameAndId, SpawnPoint, WorldInfo};
    use plank_types::{BlockPos, Difficulty, GameProfile, Vec3};

    use super::death_experience;
    use crate::game::tests::{Recorder, pump, state_with};
    use crate::game::{Inbound, ServerState};

    /// The op player `Alex`, at the world spawn.
    fn standing() -> ServerState {
        plank_mojang::testing::install_registries().expect("official server jar");
        let spawn = SpawnPoint {
            pos: BlockPos::new(0, -60, 0),
            yaw: 0.0,
            pitch: 0.0,
            ..Default::default()
        };
        let world = WorldInfo::transient("world", 5, spawn, Difficulty::Easy, false);
        let (mut state, storage, channel) = state_with(2, |_| {}, world);
        state.handle(
            Inbound::Join(JoinRequest {
                connection: 1,
                profile: GameProfile::offline("Alex"),
                client_info: None,
                latency_ms: 0,
                address: None,
                sink: Box::new(Recorder::default()),
            }),
            Instant::now(),
        );
        for _ in 0..3 {
            pump(&mut state, &storage, &channel);
            state.tick(Instant::now());
        }
        state.handle_packet(
            1,
            plank_protocol::packets::play::Serverbound::PlayerLoaded(
                plank_protocol::packets::play::PlayerLoaded,
            ),
        );
        assert!(state.admin.op(NameAndId::of(&GameProfile::offline("Alex"))));
        state
    }

    fn rose_items(state: &ServerState) -> usize {
        state
            .block_changes
            .context
            .entities
            .iter()
            .filter(|entity| {
                matches!(&entity.kind, EntityKind::Item(item)
                    if item.stack().item().name() == "minecraft:wither_rose")
            })
            .count()
    }

    /// A player a wither killed leaves a rose where they stood, or drops it without
    /// `mob_griefing`; another mob's kill leaves none.
    #[test]
    fn a_player_killed_by_a_wither_leaves_a_wither_rose() {
        use plank_game::world::BlockWorld as _;

        let rose = plank_data::blocks::default_state("minecraft:wither_rose").unwrap();
        for (killer, griefing, grows, items) in [
            ("minecraft:wither", true, true, 0),
            ("minecraft:wither", false, false, 1),
            ("minecraft:zombie", true, false, 0),
        ] {
            let mut state = standing();
            state.player_command(1, &format!("gamerule mob_griefing {griefing}"));
            state.player_command(1, "gamerule keep_inventory true");
            let feet = state.players[&1].pos();
            #[allow(clippy::cast_possible_truncation, reason = "a block coordinate")]
            let block = BlockPos::new(
                feet.x.floor() as i32,
                feet.y.floor() as i32,
                feet.z.floor() as i32,
            );
            let (x, y, z) = (block.x, block.y - 1, block.z);
            state.player_command(1, &format!("setblock {x} {y} {z} minecraft:grass_block"));
            let beside = Vec3::new(feet.x + 6.0, feet.y, feet.z);
            let nbt = plank_nbt::Compound::new().with("NoAI", true);
            state
                .summon_entity(killer, beside, Some(&nbt))
                .expect("summoned");
            state.player_command(
                1,
                &format!("damage Alex 100 minecraft:mob_attack by @e[type={killer},limit=1]"),
            );
            assert!(state.players[&1].is_dead(), "{killer}");
            assert_eq!(
                state.level_blocks().state(block) == rose,
                grows,
                "{killer} {griefing}"
            );
            assert_eq!(rose_items(&state), items, "{killer} {griefing}");
        }
    }

    #[test]
    fn death_xp_min_7l_100() {
        assert_eq!(death_experience(0, false, false), 0);
        assert_eq!(death_experience(10, false, false), 70);
        assert_eq!(death_experience(14, false, false), 98);
        assert_eq!(death_experience(15, false, false), 100);
        assert_eq!(death_experience(100, false, false), 100);
        assert_eq!(death_experience(10, true, false), 0);
        assert_eq!(death_experience(10, false, true), 0);
    }
}
