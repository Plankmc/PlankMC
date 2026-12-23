//! Sleeping in beds (vanilla `Player`, `ServerPlayer` and `ServerLevel`): starting a sleep,
//! the sleep counter, the per-level sleeping status and the night skip, and waking up.
//!
//! A bed use the block rules accepted ends with [`UseReply::StartSleep`], which starts the
//! sleep here: the bed becomes occupied, the player lies on it (position snapped to the bed's
//! sleep height, `SLEEPING` pose, sleeping position entity data), the time-since-rest stat
//! restarts and the sleeping status of the level is announced. Each tick the counter grows to
//! 100; a sleeping player wakes when the bed is gone, when the bed rule no longer allows
//! sleeping (daylight), on damage, when leaving the bed, on death or disconnect.
//!
//! The level wakes everyone when enough players sleep (the `players_sleeping_percentage`
//! rule) and have slept long enough: the overworld clock moves to the `wake_up_from_sleep`
//! marker, the weather cycle resets when it rains and every sleeper wakes.

use bytes::Bytes;
use plank_game::blocks::families::state;
use plank_game::entity::players::SleepInfo;
use plank_game::living::respawn::{Dismount, bed_rule, bed_sleep_height, leave_bed};
use plank_game::world::BlockWorld;
use plank_game::world::flags::UpdateFlags;
use plank_ports::{ConnectionId, LevelId};
use plank_protocol::encode_packet;
use plank_protocol::packets::play::entity::animate_action;
use plank_protocol::packets::play::{Animate, SystemChat};
use plank_protocol::types::VarInt;
use plank_types::{BlockPos, TextComponent, Vec3};
use rustc_hash::FxHashMap;

use super::Player;
use crate::game::ServerState;
use crate::game::tracking::Tracking;

/// The rule that decides how many players must sleep to skip the night.
const PLAYERS_SLEEPING_PERCENTAGE: &str = "players_sleeping_percentage";

/// Whether `state` is a bed of the running version: sleeping accepts every bed block the
/// version has (the straw bed included), not only the blocks of `#minecraft:beds`.
fn is_bed(state: u16) -> bool {
    plank_game::blocks::families::family(state) == plank_game::blocks::families::Family::Bed
}

/// `SleepStatus.sleepersNeeded`: `max(1, ceil(active * percentage / 100))`, in Java's float
/// arithmetic.
fn sleepers_needed(active: i32, percentage: i32) -> i32 {
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "vanilla computes this in float and narrows back"
    )]
    let needed = ((active as f32) * (percentage as f32) / 100.0).ceil() as i32;
    needed.max(1)
}

/// `SleepStatus.update`'s counts: active players (not spectators) and sleeping ones.
fn sleep_counts(players: &FxHashMap<ConnectionId, Player>) -> (i32, i32) {
    let mut active = 0;
    let mut sleeping = 0;
    for player in players.values() {
        if player.is_spectator() {
            continue;
        }
        active += 1;
        if player.sleeping().is_some() {
            sleeping += 1;
        }
    }
    (active, sleeping)
}

/// `SleepStatus.areEnoughDeepSleeping`: sleeping players whose counter reached 100.
fn deep_sleepers(players: &FxHashMap<ConnectionId, Player>) -> i32 {
    let mut deep = 0;
    for player in players.values() {
        if player.sleeping().is_some() && player.sleep_counter() >= 100 {
            deep += 1;
        }
    }
    deep
}

/// `SleepStatus.update` with Paper's change: whether the counts `(active, sleeping)`
/// changed enough to announce — someone is asleep now (Paper's `anySleep`, which covers
/// the vanilla was-asleep clause) and either count moved. The last sleeper getting up
/// therefore says nothing.
fn sleep_status_changed(old: (i32, i32), new: (i32, i32)) -> bool {
    new.1 > 0 && (old.0 != new.0 || old.1 != new.1)
}

/// `ServerLevel.announceSleepStatus`: the skipping message or the "x/y players sleeping"
/// one, above the hotbar of every player of the level.
fn announce_status(players: &mut FxHashMap<ConnectionId, Player>, percentage: i32) {
    if percentage > 100 {
        return;
    }
    let (active, sleeping) = sleep_counts(players);
    let needed = sleepers_needed(active, percentage);
    let content = if sleeping >= needed {
        TextComponent::translatable("sleep.skipping_night", Vec::new())
    } else {
        TextComponent::translatable(
            "sleep.players_sleeping",
            vec![
                TextComponent::text(sleeping.to_string()),
                TextComponent::text(needed.to_string()),
            ],
        )
    };
    for player in players.values_mut() {
        player.send(&SystemChat {
            content: content.clone(),
            overlay: true,
        });
    }
}

/// `ServerPlayer.startSleepInBed`'s super call and its bookkeeping: the bed's occupied state,
/// the lying position, pose and synched data, the rest stat and the status message.
impl ServerState {
    /// Starts the sleep of `connection` in the bed whose head is `pos`.
    pub(in crate::game) fn start_sleep(&mut self, connection: ConnectionId, pos: BlockPos) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        // `ServerPlayer.startSleepInBed`: an already sleeping or dead player gets
        // `OTHER_PROBLEM`, which has no message.
        if player.sleeping().is_some() || player.is_dead() {
            return;
        }
        let percentage = self
            .world
            .level_state
            .rules()
            .get_int(PLAYERS_SLEEPING_PERCENTAGE)
            .unwrap_or(100);
        // The bed may have changed since the use was checked.
        let (bed_state, sleep_height) = {
            let blocks = self.level_blocks();
            let state = blocks.state(pos);
            (state, bed_sleep_height(&blocks, state, pos))
        };
        let Some(sleep_height) = sleep_height.filter(|_| is_bed(bed_state)) else {
            return;
        };
        // Which bed this is decides the statistic (`getSleptInBedStatType`); whether its
        // rule can set the spawn decides the trigger (`SLEPT_IN_BED` only then).
        let straw = state::name(bed_state) == "minecraft:straw_bed";
        let rule = {
            let blocks = self.level_blocks();
            bed_rule(blocks.context_ref().environment.dimension, straw)
        };
        let can_set_spawn = {
            let blocks = self.level_blocks();
            rule.can_set_spawn.test(&blocks)
        };
        if state::get_bool(bed_state, "occupied") {
            return;
        }
        // `LivingEntity.startSleeping`: a rider stops riding first.
        crate::game::riding::dismount_now(self, connection);
        let occupied = state::with_bool(bed_state, "occupied", true);
        if !self
            .level_blocks()
            .set_block_default(pos, occupied, UpdateFlags::ALL)
        {
            return;
        }
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let (yaw, pitch) = (player.yaw(), player.pitch());
        player.set_sleeping(Some(SleepInfo { pos, timer: 0 }));
        player.set_sleep_counter(0);
        player.movement.vitals.body.motion = Vec3::default();
        // `LivingEntity.startSleeping`: `needsSync` (the bed's position goes out at once).
        player.movement.vitals.body.needs_sync = true;
        player.set_sleeping_pose();
        player.rest.reset();
        let bed = Vec3::new(
            f64::from(pos.x) + 0.5,
            sleep_height + 0.125,
            f64::from(pos.z) + 0.5,
        );
        player.teleport_to(bed, yaw, pitch);
        // `resetStat(TIME_SINCE_REST)` and `awardStat(bedBlock.getSleptInBedStatType())`:
        // the straw bed has its own statistic. Both go through the one award path, so the
        // counter and the objectives watching these statistics move together, once.
        self.reset_stat(
            connection,
            plank_game::stat::StatKey::custom(plank_game::stat::custom::TIME_SINCE_REST),
        );
        let slept_stat = if straw {
            plank_game::stat::custom::SLEEP_IN_STRAW_BED
        } else {
            plank_game::stat::custom::SLEEP_IN_BED
        };
        self.award_stat(connection, plank_game::stat::StatKey::custom(slept_stat), 1);
        // Both values change in the same tick in vanilla, so the tracker sends them in one
        // `set_entity_data` (sorted by index: pose 6, sleeping position 14).
        self.tracking.sync_sleeping_pos(connection, Some(pos));
        self.tracking.sync_pose(
            connection,
            plank_protocol::packets::play::entity::pose::SLEEPING,
        );
        // `ServerLevel.canSleepThroughNights`: the night can never be skipped.
        if percentage > 100 {
            self.send_player_message(connection, "sleep.not_possible", &[], true);
        }
        self.update_sleeping_player_list();
        // `CriteriaTriggers.SLEPT_IN_BED.trigger(player)`, only when the bed rule can set
        // the spawn (never for a straw bed).
        if can_set_spawn {
            self.trigger(
                connection,
                crate::game::advancements::TriggerEvent::SleptInBed,
            );
        }
    }

    /// One tick of a player's sleep counter and bed checks (`Player.tick` and
    /// `LivingEntity.tick`), or of the rest stat while awake.
    pub(in crate::game) fn tick_player_sleep(&mut self, connection: ConnectionId) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        if let Some(sleep) = player.sleeping() {
            let counter = (player.sleep_counter() + 1).min(100);
            let pos = sleep.pos;
            let can_interact = !player.is_dead() && !player.is_spectator();
            if let Some(player) = self.players.get_mut(&connection) {
                player.set_sleep_counter(counter);
                player.set_sleep_timer(counter);
            }
            let straw = {
                let blocks = self.level_blocks();
                let state = blocks.state(pos);
                state::name(state) == "minecraft:straw_bed"
            };
            let (exists, can_sleep) = {
                let blocks = self.level_blocks();
                let state = blocks.state(pos);
                let exists = is_bed(state) && bed_sleep_height(&blocks, state, pos).is_some();
                let rule = bed_rule(blocks.context_ref().environment.dimension, straw);
                (exists, rule.can_sleep.test(&blocks))
            };
            if !can_interact || !exists {
                // `LivingEntity.tick`: stopSleeping (forceful).
                self.wake_player(connection, true, true);
            } else if !can_sleep {
                // `Player.tick`: the bed no longer lets the player sleep (daylight).
                self.wake_player(connection, false, true);
            }
            return;
        }
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        let counter = player.sleep_counter();
        if counter > 0 {
            let counter = counter + 1;
            player.set_sleep_counter(if counter >= 110 { 0 } else { counter });
        }
    }

    /// The level's sleep check at the top of its tick (`ServerLevel.tick`): when enough
    /// players sleep and have slept long enough, move the clock to morning, wake everyone and
    /// reset the weather cycle when it rains.
    pub(in crate::game) fn tick_level_sleep(&mut self) {
        let percentage = self
            .world
            .level_state
            .rules()
            .get_int(PLAYERS_SLEEPING_PERCENTAGE)
            .unwrap_or(100);
        let (active, sleeping) = self.level_sleep_counts();
        if sleeping == 0 {
            return;
        }
        let needed = sleepers_needed(active, percentage);
        if sleeping < needed || deep_sleepers(&self.players) < needed {
            return;
        }
        if self.world.level_state.advance_time()
            && let Some(clock) = crate::game::level::default_clock(self.world.name())
            && let Some((_, packet)) = self
                .world
                .level_state
                .move_clock_to_time_marker(&clock, "wake_up_from_sleep")
        {
            for player in self.players.values_mut() {
                player.send(&packet);
            }
        }
        let sleepers: Vec<ConnectionId> = self
            .players
            .iter()
            .filter(|(_, player)| player.sleeping().is_some())
            .map(|(connection, _)| *connection)
            .collect();
        for connection in sleepers {
            self.wake_player(connection, false, false);
        }
        // `SleepStatus.removeAllSleepers` of the night skip.
        self.sleep_status.1 = 0;
        if self.world.level_state.rules().get_bool("advance_weather")
            && self.world.level_state.weather().is_raining()
        {
            self.world.level_state.weather_mut().reset_cycle();
        }
    }

    /// Wakes `connection` from its bed (`ServerPlayer.stopSleepInBed`): the bed is left
    /// ([`leave_bed`]) and the rest is [`Self::finish_wake`].
    pub(in crate::game) fn wake_player(
        &mut self,
        connection: ConnectionId,
        forceful: bool,
        update_list: bool,
    ) {
        let Some((sleep, pos, yaw, pitch)) = self.players.get(&connection).and_then(|player| {
            Some((
                player.sleeping()?,
                player.pos(),
                player.yaw(),
                player.pitch(),
            ))
        }) else {
            return;
        };
        let stand = {
            let inputs = self.level_inputs();
            let mut world = crate::game::block_world::LevelBlocks::new(
                &mut self.world.chunks,
                &mut self.block_changes,
                inputs.game_time,
                inputs.obstacles,
            )
            .with_building_entities()
            .with_players(inputs.players)
            .with_viewers(inputs.viewers);
            stand_up(&mut world, sleep.pos, pos, yaw, pitch)
        };
        // The teleport of `ServerPlayer.stopSleepInBed` zeroes the server-side motion.
        if let Some(player) = self.players.get_mut(&connection) {
            player.movement.vitals.body.motion = Vec3::default();
        }
        self.finish_wake(connection, stand, forceful, update_list);
    }

    /// [`finish_wake`] with the level's sleeping list when `update_list`.
    pub(in crate::game) fn finish_wake(
        &mut self,
        connection: ConnectionId,
        stand: StandUp,
        forceful: bool,
        update_list: bool,
    ) {
        let percentage = self
            .world
            .level_state
            .rules()
            .get_int(PLAYERS_SLEEPING_PERCENTAGE)
            .unwrap_or(100);
        let announce = update_list.then_some((&mut self.sleep_status, percentage));
        finish_wake(
            &mut self.players,
            &mut self.tracking,
            connection,
            stand,
            forceful,
            announce,
        );
    }

    /// `ServerPlayer.readAdditionalSaveData`: a player saved asleep is awake at once
    /// (`stopSleeping`), before it is in the level, so nothing is sent for it.
    pub(in crate::game) fn wake_loaded_player(&mut self, player: &mut Player) {
        let Some(sleep) = player.sleeping() else {
            return;
        };
        let (pos, yaw, pitch) = (player.pos(), player.yaw(), player.pitch());
        let stand = stand_up(&mut self.level_blocks(), sleep.pos, pos, yaw, pitch);
        player.set_pos(stand.pos);
        player.yaw = stand.yaw;
        player.pitch = stand.pitch;
        player.set_standing_pose();
        player.set_sleeping(None);
    }

    /// [`sleep_counts`] of the level worked on, with the players whose exit from the end
    /// waits and leads here: the official server has them here already, awake.
    fn level_sleep_counts(&self) -> (i32, i32) {
        let (mut active, sleeping) = sleep_counts(&self.players);
        let spawn_level = self.spawn_level();
        for player in self.levels.away.values() {
            let bound_for = player
                .living
                .respawn
                .config
                .and_then(|_| LevelId::from_name(player.living.respawn.config_dimension()))
                .unwrap_or(spawn_level);
            if player.awaiting_exit() && !player.is_spectator() && bound_for == self.world.level {
                active += 1;
            }
        }
        (active, sleeping)
    }

    /// `ServerLevel.updateSleepingPlayerList`: recompute the sleep counts of the level
    /// worked on and announce the status above the hotbar only when they changed (with
    /// Paper's `anySleep` gate in [`sleep_status_changed`]). An empty level keeps the
    /// last counts, as the official guard does.
    pub(in crate::game) fn update_sleeping_player_list(&mut self) {
        if self.players.is_empty() {
            return;
        }
        let percentage = self
            .world
            .level_state
            .rules()
            .get_int(PLAYERS_SLEEPING_PERCENTAGE)
            .unwrap_or(100);
        let current = self.level_sleep_counts();
        let changed = sleep_status_changed(self.sleep_status, current);
        self.sleep_status = current;
        if changed {
            announce_status(&mut self.players, percentage);
        }
    }
}

/// Where a woken player stands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::game) struct StandUp {
    /// Its feet.
    pub(in crate::game) pos: Vec3,
    /// Its yaw.
    pub(in crate::game) yaw: f32,
    /// Its pitch.
    pub(in crate::game) pitch: f32,
}

/// `LivingEntity.stopSleeping`'s world part for a player at `pos` asleep in `bed`
/// ([`leave_bed`]); without a bed block it gets up where it lies.
pub(in crate::game) fn stand_up(
    world: &mut dyn BlockWorld,
    bed: BlockPos,
    pos: Vec3,
    yaw: f32,
    pitch: f32,
) -> StandUp {
    leave_bed(world, bed, yaw, Dismount::PLAYER).map_or(
        StandUp { pos, yaw, pitch },
        |(pos, yaw)| StandUp {
            pos,
            yaw,
            pitch: 0.0,
        },
    )
}

/// The player's part of `ServerPlayer.stopSleepInBed` once the bed is left, in its order:
/// the wake-up animation, the standing pose, the level's sleep counts (`announce` carries
/// the last ones and the `players_sleeping_percentage` rule when the wake updates the
/// list), then the teleport.
pub(in crate::game) fn finish_wake(
    players: &mut FxHashMap<ConnectionId, Player>,
    tracking: &mut Tracking,
    connection: ConnectionId,
    stand: StandUp,
    forceful: bool,
    announce: Option<(&mut (i32, i32), i32)>,
) {
    let Some(entity_id) = players.get(&connection).map(Player::entity_id) else {
        return;
    };
    if let Ok(bytes) = encode_packet(&Animate {
        entity_id: VarInt(entity_id),
        action: animate_action::WAKE_UP,
    }) {
        tracking.send_to_player_viewers_and_self(connection, &Bytes::from(bytes), players);
    }
    let Some(player) = players.get_mut(&connection) else {
        return;
    };
    player.set_standing_pose();
    player.wake_up();
    player.set_sleep_counter(if forceful { 0 } else { 100 });
    tracking.sync_sleeping_pos(connection, None);
    tracking.sync_pose(
        connection,
        plank_protocol::packets::play::entity::pose::STANDING,
    );
    if let Some((status, percentage)) = announce {
        let current = sleep_counts(players);
        let changed = sleep_status_changed(*status, current);
        *status = current;
        if changed {
            announce_status(players, percentage);
        }
    }
    if let Some(player) = players.get_mut(&connection) {
        player.teleport_to(stand.pos, stand.yaw, stand.pitch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleepers_needed_is_the_vanilla_float_ceil() {
        // SleepStatus.sleepersNeeded: max(1, ceil(active * percentage / 100)).
        assert_eq!(sleepers_needed(1, 100), 1);
        assert_eq!(sleepers_needed(2, 100), 2);
        assert_eq!(sleepers_needed(3, 50), 2);
        assert_eq!(sleepers_needed(3, 1), 1);
        assert_eq!(sleepers_needed(0, 100), 1);
        assert_eq!(sleepers_needed(6, 101), 7);
    }

    #[test]
    fn sleep_status_announces_only_on_a_change_with_a_sleeper() {
        // `SleepStatus.update` + Paper's `anySleep`: a start, a join and a leave while
        // someone sleeps announce; the last sleeper getting up does not.
        assert!(sleep_status_changed((2, 0), (2, 1)));
        assert!(sleep_status_changed((2, 1), (3, 1)));
        assert!(sleep_status_changed((3, 1), (2, 1)));
        assert!(sleep_status_changed((2, 2), (2, 1)));
        assert!(!sleep_status_changed((2, 1), (2, 0)));
        assert!(!sleep_status_changed((2, 0), (3, 0)));
        assert!(!sleep_status_changed((2, 1), (2, 1)));
    }

    #[test]
    fn the_wake_search_uses_the_full_vanilla_offsets() {
        use plank_game::world::flags::UpdateFlags;
        use plank_game::world::memory::MemoryWorld;
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut world = MemoryWorld::new();
        let floor = plank_data::blocks::default_state("minecraft:stone").unwrap();
        for x in -3..=3 {
            for z in -3..=3 {
                world.set_block_default(BlockPos::new(x, -61, z), floor, UpdateFlags::ALL);
            }
        }
        let bed = BlockPos::new(0, -60, 0);
        // Facing north, yaw 0: the side tried first is east.
        let search = |world: &MemoryWorld| {
            plank_game::living::respawn::bed_stand_up(
                world,
                bed,
                plank_game::world::Direction::North,
                0.0,
            )
        };
        let first = search(&world).expect("a spot");
        assert_eq!(first, Vec3::new(1.5, -60.0, 0.5));
        // A fence blocks the player's box there: the search moves to the next offset.
        let fence = plank_data::blocks::default_state("minecraft:oak_fence").unwrap();
        world.set_block_default(BlockPos::new(1, -60, 0), fence, UpdateFlags::ALL);
        world.set_block_default(BlockPos::new(1, -59, 0), fence, UpdateFlags::ALL);
        let second = search(&world).expect("another spot");
        assert_ne!(second, first);
    }
}
