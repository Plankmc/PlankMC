//! World state through the game loop (M6 W1-D): `/tick` gating and packets, the real ticking
//! state on join, game rules, weather, difficulty, clocks, spawn and the level save.

#![allow(clippy::float_cmp)] // packet values are copied or exactly representable

use plank_ports::{DifficultySetting, GameRuleSetting, LevelId};
use plank_protocol::Packet;
use plank_protocol::packets::play::{
    ChangeDifficulty, EntityEvent, GameEvent, SetDefaultSpawnPosition, SetTime, TickingState,
    TickingStep, game_event,
};
use plank_types::{GameProfile, TextComponent};

use super::*;
use crate::game::level::MoveResult;
use crate::game::world_state::game_rules::{GameRuleError, RuleValue};

/// Every packet of type `P` sent to `client` so far, decoded.
fn sent<P: Packet + Decode>(client: &Recorder) -> Vec<P> {
    client
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            Outbound::Packet(bytes) if packet_id(bytes) == Some(P::ID) => {
                let mut body: &[u8] = bytes;
                VarInt::decode(&mut body).ok()?;
                plank_protocol::decode_exact::<P>(body).ok()
            }
            _ => None,
        })
        .collect()
}

fn overworld_ticks(state: &ServerState) -> i64 {
    state
        .clock_total_ticks(LevelId::OVERWORLD, "minecraft:overworld")
        .unwrap()
}

#[test]
fn join_sends_the_real_ticking_state() {
    let (mut state, storage, rx) = state(2);
    let first = join(&mut state, &storage, &rx, 1, "Alex");
    assert_eq!(
        sent::<TickingState>(&first),
        [TickingState {
            tick_rate: 20.0,
            frozen: false
        }]
    );
    assert_eq!(
        sent::<TickingStep>(&first),
        [TickingStep { steps: VarInt(0) }]
    );

    state.set_tick_rate(40.0);
    state.tick_freeze(true);
    state.tick_step(5);
    // The joined player saw every change.
    assert_eq!(sent::<TickingState>(&first).len(), 3);
    assert_eq!(
        sent::<TickingStep>(&first).last(),
        Some(&TickingStep { steps: VarInt(5) })
    );

    let second = join(&mut state, &storage, &rx, 2, "Steve");
    assert_eq!(
        sent::<TickingState>(&second),
        [TickingState {
            tick_rate: 40.0,
            frozen: true
        }]
    );
    assert_eq!(
        sent::<TickingStep>(&second),
        [TickingStep { steps: VarInt(5) }]
    );
}

#[test]
fn freezing_stops_game_time_clocks_and_weather_and_steps_run_them() {
    let (mut state, _storage, _rx) = state(2);
    state.tick(Instant::now());
    let (time, clock) = (state.current_game_time(), overworld_ticks(&state));
    state.tick_freeze(true);
    state.set_weather_rain(LevelId::OVERWORLD, Some(1000));
    // The freeze takes effect when the next tick starts.
    for _ in 0..5 {
        state.tick(Instant::now());
    }
    assert_eq!(state.current_game_time(), time);
    assert_eq!(overworld_ticks(&state), clock);
    assert_eq!(state.weather().rain_level(), 0.0);
    assert!(!state.world.ticking.runs_normally);

    assert!(state.tick_step(3));
    for _ in 0..10 {
        state.tick(Instant::now());
    }
    assert_eq!(state.current_game_time(), time + 3);
    assert_eq!(overworld_ticks(&state), clock + 3);
    assert!(!state.tick_stop_stepping(), "the step is over");

    state.tick_freeze(false);
    state.tick(Instant::now());
    assert_eq!(state.current_game_time(), time + 4);
    assert!(state.world.ticking.runs_normally);
    assert!(!state.tick_step(1), "not frozen");
}

/// Vanilla ticks the world border only while the game runs normally
/// (`ServerLevel.tick` gates `getWorldBorder().tick()` on it): under `/tick freeze` a
/// moving border stands still, and stepped ticks move it by exactly the stepped count.
#[test]
fn a_moving_border_stops_under_tick_freeze() {
    let (mut state, _storage, _rx) = state(2);
    let game_time = state.current_game_time();
    let border = &mut state.world.chunks.world_border;
    border.set_size(2_000.0);
    border.lerp_size_between(2_000.0, 1_000.0, 1_000, game_time);
    assert_eq!(border.size(), 2_000.0);
    assert_eq!(border.lerp_time(), 1_000);

    state.tick_freeze(true);
    for _ in 0..10 {
        state.tick(Instant::now());
    }
    let border = &state.world.chunks.world_border;
    assert_eq!(border.size(), 2_000.0, "frozen: the border does not move");
    assert_eq!(border.lerp_time(), 1_000);

    assert!(state.tick_step(5));
    for _ in 0..10 {
        state.tick(Instant::now());
    }
    let border = &state.world.chunks.world_border;
    assert_eq!(border.lerp_time(), 995, "five stepped ticks ran the border");
    assert_eq!(border.size(), 1_995.0);

    // The step is spent: frozen again, the border stands where the steps left it.
    for _ in 0..5 {
        state.tick(Instant::now());
    }
    let border = &state.world.chunks.world_border;
    assert_eq!(border.size(), 1_995.0);
    assert_eq!(border.lerp_time(), 995);
}

#[test]
fn sprinting_ticks_without_waiting_and_restores_the_frozen_state() {
    let (mut state, _storage, _rx) = state(2);
    state.tick_freeze(true);
    state.tick(Instant::now());
    let time = state.current_game_time();
    assert!(!state.tick_sprint(4));
    let mut sprints = 0;
    for _ in 0..10 {
        if state.check_sprint_tick(Instant::now()) {
            sprints += 1;
        }
        state.tick(Instant::now());
        state.tick_rate.end_tick_work(Instant::now());
    }
    assert_eq!(sprints, 4);
    assert!(!state.tick_rate().is_sprinting());
    assert!(state.tick_rate().is_frozen());
    // The first tick after the request is not a sprint tick (`runGameElements` is still false
    // from the frozen tick when it is checked) but runs the game; then the four sprint ticks.
    assert_eq!(state.current_game_time(), time + 5);
    assert!(!state.tick_stop_sprinting());
    assert_eq!(
        state.tick_query().status,
        crate::game::tick_rate::TickStatus::Frozen
    );
}

#[test]
fn difficulty_changes_are_broadcast_and_saved() {
    let (mut state, storage, rx) = state(2);
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    assert_eq!(state.difficulty(), Difficulty::Easy);
    assert!(state.set_difficulty(Difficulty::Hard, true));
    state.set_difficulty_locked(true);
    assert!(!state.set_difficulty(Difficulty::Peaceful, false), "locked");
    assert_eq!(state.difficulty(), Difficulty::Hard);
    let packets = sent::<ChangeDifficulty>(&client);
    assert_eq!(
        packets[1..],
        [
            ChangeDifficulty {
                difficulty: VarInt(3),
                locked: false
            },
            ChangeDifficulty {
                difficulty: VarInt(3),
                locked: true
            }
        ]
    );
    let save = state
        .world
        .level_state
        .save_request(plank_types::GameMode::Survival);
    assert_eq!(
        save.difficulty,
        Some(DifficultySetting {
            difficulty: Difficulty::Hard,
            locked: true
        })
    );
}

#[test]
fn hardcore_worlds_stay_hard() {
    let mut world = info();
    world.hardcore = true;
    let (mut state, _storage, _rx) = state_with(2, |_| {}, world);
    assert!(state.set_difficulty(Difficulty::Peaceful, true));
    assert_eq!(state.difficulty(), Difficulty::Hard);
}

#[test]
fn game_rules_load_set_with_side_effects_and_save() {
    let mut world = info();
    world.game_rules = vec![
        ("keep_inventory".to_owned(), GameRuleSetting::Bool(true)),
        ("random_tick_speed".to_owned(), GameRuleSetting::Int(9)),
    ];
    let (mut state, storage, rx) = state_with(2, |_| {}, world);
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    assert!(state.game_rule_bool("keep_inventory"));
    assert!(state.game_rule_bool("minecraft:send_command_feedback"));
    assert_eq!(state.game_rule_int("random_tick_speed"), Some(9));

    assert_eq!(
        state.set_game_rule("keep_inventory", RuleValue::Bool(true)),
        Err(GameRuleError::NotSet {
            rule: "keep_inventory",
            value: RuleValue::Bool(true)
        })
    );
    state
        .set_game_rule("reduced_debug_info", RuleValue::Bool(true))
        .unwrap();
    let entity_id = state.players[&1].entity_id();
    // The join's op-level event (24-28) is not part of this check.
    let events: Vec<EntityEvent> = sent::<EntityEvent>(&client)
        .into_iter()
        .filter(|e| !(24..=28).contains(&e.event))
        .collect();
    assert_eq!(
        events,
        [EntityEvent {
            entity_id,
            event: 22
        }]
    );
    state
        .set_game_rule("immediate_respawn", RuleValue::Bool(true))
        .unwrap();
    assert!(sent::<GameEvent>(&client).contains(&GameEvent {
        event: game_event::IMMEDIATE_RESPAWN,
        param: 1.0
    }));
    // advance_time off: every clock is resent with rate 0.
    let before = sent::<SetTime>(&client).len();
    state
        .set_game_rule("advance_time", RuleValue::Bool(false))
        .unwrap();
    let resync = sent::<SetTime>(&client);
    assert_eq!(resync.len(), before + 1);
    assert!(resync.last().unwrap().clocks.iter().all(|c| c.rate == 0.0));

    let save = state
        .world
        .level_state
        .save_request(plank_types::GameMode::Survival);
    let rules = save.game_rules.unwrap();
    assert!(rules.contains(&("keep_inventory".to_owned(), GameRuleSetting::Bool(true))));
    assert!(rules.contains(&("advance_time".to_owned(), GameRuleSetting::Bool(false))));
    assert!(rules.contains(&("random_tick_speed".to_owned(), GameRuleSetting::Int(9))));
}

#[test]
fn the_join_reflects_rules_and_weather() {
    let mut world = info();
    world.game_rules = vec![("reduced_debug_info".to_owned(), GameRuleSetting::Bool(true))];
    world.weather = plank_ports::WeatherSnapshot {
        raining: true,
        rain_time: 500,
        thunder_time: 500,
        ..plank_ports::WeatherSnapshot::default()
    };
    let (mut state, storage, rx) = state_with(2, |_| {}, world);
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    let login = sent::<plank_protocol::packets::play::Login>(&client);
    assert!(login[0].reduced_debug_info);
    assert!(login[0].show_death_screen);
    let events = sent::<GameEvent>(&client);
    assert_eq!(
        events[..4],
        [
            GameEvent {
                event: game_event::START_RAINING,
                param: 0.0
            },
            GameEvent {
                event: game_event::RAIN_LEVEL_CHANGE,
                param: 1.0
            },
            GameEvent {
                event: game_event::THUNDER_LEVEL_CHANGE,
                param: 0.0
            },
            GameEvent {
                event: game_event::LEVEL_CHUNKS_LOAD_START,
                param: 0.0
            },
        ]
    );
}

#[test]
fn weather_commands_reach_players_through_the_cycle() {
    let (mut state, storage, rx) = state(2);
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    assert_eq!(
        state.set_weather_thunder(LevelId::OVERWORLD, Some(6000)),
        6000
    );
    for _ in 0..30 {
        state.tick(Instant::now());
    }
    assert!(state.weather().is_raining());
    let events = sent::<GameEvent>(&client);
    assert!(events.contains(&GameEvent {
        event: game_event::START_RAINING,
        param: 0.0
    }));
    assert!(
        events
            .iter()
            .any(|e| e.event == game_event::THUNDER_LEVEL_CHANGE && e.param > 0.0)
    );
    let save = state
        .world
        .level_state
        .save_request(plank_types::GameMode::Survival);
    let weather = save.weather.unwrap();
    assert!(weather.raining && weather.thundering);
    assert_eq!(weather.rain_time, 6000 - 30);
}

/// Paper's `/weather` acts on the source's level (`WeatherCommand` passes
/// `source.getLevel()`): thunder commanded in the nether leaves the overworld's weather
/// clear and is kept in the nether's own weather state.
#[test]
fn weather_commanded_in_the_nether_leaves_the_overworld_alone() {
    use super::levels::{state_with_levels, three_levels};
    use plank_ports::LevelId;

    let (mut state, _storage, _rx) =
        state_with_levels(three_levels(), &[LevelId::NETHER, LevelId::END]);
    state.console_command("weather clear 100000");
    state.console_command("execute in minecraft:the_nether run weather thunder 6000");
    let overworld = state
        .level_world(LevelId::OVERWORLD)
        .unwrap()
        .level_state
        .weather()
        .snapshot();
    assert!(
        !overworld.raining && !overworld.thundering,
        "overworld weather after a nether thunder command: {overworld:?}"
    );
    let nether = state
        .level_world(LevelId::NETHER)
        .unwrap()
        .level_state
        .weather()
        .snapshot();
    assert!(
        nether.raining && nether.thundering && nether.rain_time == 6000,
        "nether weather after its thunder command: {nether:?}"
    );
    // The nether's weather does not advance (its dimension can have no weather, as in
    // Paper's `advanceWeatherCycle`), while the overworld's forced clear counts down.
    for _ in 0..10 {
        state.tick(Instant::now());
    }
    let nether = state
        .level_world(LevelId::NETHER)
        .unwrap()
        .level_state
        .weather()
        .snapshot();
    assert_eq!(
        nether.rain_time, 6000,
        "the nether weather timers do not advance"
    );
    let overworld = state
        .level_world(LevelId::OVERWORLD)
        .unwrap()
        .level_state
        .weather()
        .snapshot();
    assert_eq!(overworld.clear_weather_time, 100_000 - 10);
}

/// Paper's named clocks live in the source level's clock manager (`time` defaults to
/// `affects-all-worlds: false`): setting `minecraft:overworld` from the nether moves the
/// nether manager's clock only, its `set_time` update reaches the nether's players only,
/// and the default form from the end uses the end manager's `the_end` clock.
#[test]
fn named_clocks_are_per_level_and_time_acts_on_the_source_level() {
    use super::levels::{state_with_levels, three_levels};
    use crate::game::player::{LevelChange, LevelTransition};
    use plank_ports::LevelId;

    let (mut state, storage, rx) =
        state_with_levels(three_levels(), &[LevelId::NETHER, LevelId::END]);
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    let bea = join(&mut state, &storage, &rx, 2, "Bea");
    let nether = LevelTransition::new(
        LevelId::NETHER,
        plank_types::Vec3::new(8.5, 70.0, 8.5),
        0.0,
        0.0,
    );
    assert_eq!(state.change_level(2, nether), LevelChange::Moved);
    let clock_in = |state: &ServerState, level: LevelId, id: &str| {
        state
            .level_world(level)
            .unwrap()
            .level_state
            .clock(id)
            .map(|clock| clock.total_ticks)
    };

    let alex_marks = sent::<SetTime>(&alex).len();
    state.console_command(
        "execute in minecraft:the_nether run time of minecraft:overworld set 6000",
    );
    assert_eq!(
        clock_in(&state, LevelId::NETHER, "minecraft:overworld"),
        Some(6000),
        "the nether manager's overworld clock"
    );
    assert_ne!(
        clock_in(&state, LevelId::OVERWORLD, "minecraft:overworld"),
        Some(6000),
        "the overworld manager's clock is not set from the nether"
    );
    // Bea (in the nether) got the update; Alex (in the overworld) got no new set_time.
    assert!(
        sent::<SetTime>(&bea)
            .iter()
            .any(|p| p.clocks.iter().any(|c| c.total_ticks.0 == 6000)),
        "the nether player sees the nether clock change"
    );
    assert_eq!(
        sent::<SetTime>(&alex).len(),
        alex_marks,
        "the overworld player sees no set_time for another level's clock"
    );

    // The other way round: the console (overworld) sets its own manager only.
    state.console_command("time of minecraft:overworld set 1000");
    assert_eq!(
        clock_in(&state, LevelId::OVERWORLD, "minecraft:overworld"),
        Some(1000)
    );
    assert_eq!(
        clock_in(&state, LevelId::NETHER, "minecraft:overworld"),
        Some(6000)
    );

    // The default form from the end is the end level's default clock in the end manager.
    state.console_command("execute in minecraft:the_end run time set 50");
    assert_eq!(
        clock_in(&state, LevelId::END, "minecraft:the_end"),
        Some(50)
    );
    assert_ne!(
        clock_in(&state, LevelId::OVERWORLD, "minecraft:the_end"),
        Some(50),
        "the overworld manager's the_end clock is not set from the end"
    );
}

/// Paper ticks every level's own game time (`createLevel` passes `tickTime` for all
/// levels, and `tickTime` increments the level's own saved counter): a nether stored at
/// game time 5000 past the overworld keeps that distance while both tick, and each level
/// saves its own counter.
#[test]
fn each_level_keeps_its_own_game_time() {
    use super::levels::{state_with_levels, three_levels};

    let (mut state, storage, _rx) =
        state_with_levels(three_levels(), &[LevelId::NETHER, LevelId::END]);
    let times = |state: &ServerState| {
        (
            state
                .level_world(LevelId::OVERWORLD)
                .unwrap()
                .level_state
                .game_time(),
            state
                .level_world(LevelId::NETHER)
                .unwrap()
                .level_state
                .game_time(),
            state
                .level_world(LevelId::END)
                .unwrap()
                .level_state
                .game_time(),
        )
    };
    let (ow, ne, en) = times(&state);
    assert_eq!(ne - ow, 5_000, "the nether starts at its stored game time");
    assert_eq!(en - ow, 9_000, "the end starts at its stored game time");
    for _ in 0..7 {
        state.tick(Instant::now());
    }
    let (ow2, ne2, en2) = times(&state);
    assert_eq!((ow2 - ow, ne2 - ne, en2 - en), (7, 7, 7));
    assert_eq!(ne2 - ow2, 5_000);

    storage.clear_requests();
    state.save_level();
    storage.complete_all();
    let saved: Vec<i64> = storage
        .requests()
        .iter()
        .filter_map(|request| match request {
            plank_ports::testing::Request::SaveLevel(game_time) => Some(*game_time),
            _ => None,
        })
        .collect();
    assert_eq!(saved, [ow2, ne2, en2], "each level saves its own game time");
}

#[test]
fn time_operations_follow_the_clock_manager() {
    let (mut state, storage, rx) = state(2);
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    assert_eq!(
        state.default_clock().as_deref(),
        Some("minecraft:overworld")
    );
    assert_eq!(
        state.clock_ids(LevelId::OVERWORLD),
        ["minecraft:overworld", "minecraft:the_end"]
    );
    let before = sent::<SetTime>(&client).len();
    let ow = LevelId::OVERWORLD;

    assert!(state.set_clock_total_ticks(ow, "overworld", 1000));
    assert_eq!(overworld_ticks(&state), 1000);
    assert_eq!(
        state.add_clock_ticks(ow, "minecraft:overworld", -5000),
        Some(0)
    );
    assert_eq!(
        state.add_clock_ticks(ow, "minecraft:overworld", 7000),
        Some(7000)
    );
    assert_eq!(
        state.move_clock_to_time_marker(ow, "minecraft:overworld", "minecraft:noon"),
        Some(MoveResult::Moved)
    );
    assert_eq!(overworld_ticks(&state), 30_000, "the next noon");
    assert_eq!(
        state.move_clock_to_time_marker(ow, "minecraft:overworld", "noon"),
        Some(MoveResult::NotMoved)
    );
    assert_eq!(
        state.move_clock_to_time_marker(ow, "minecraft:overworld", "teatime"),
        Some(MoveResult::NoTimeMarkerFound)
    );
    assert_eq!(
        state.move_clock_to_time_marker(ow, "example:moon", "noon"),
        None
    );
    assert!(state.set_clock_paused(ow, "minecraft:overworld", true));
    assert!(state.set_clock_rate(ow, "minecraft:overworld", 2.5));
    assert_eq!(
        state.clock_rate_and_paused(ow, "minecraft:overworld"),
        Some((2.5, true))
    );
    assert!(!state.set_clock_total_ticks(ow, "example:moon", 1));
    assert_eq!(state.timeline_ticks(ow, "minecraft:day"), Some(6000));
    assert_eq!(state.timeline_repetitions(ow, "minecraft:day"), Some(1));
    assert_eq!(state.timeline_ticks(ow, "minecraft:nope"), None);
    assert_eq!(
        state.command_time_markers("overworld"),
        [
            "minecraft:day",
            "minecraft:midnight",
            "minecraft:night",
            "minecraft:noon"
        ]
    );

    // One `set_time` per change (markers broadcast whatever the result), each carrying
    // only the changed clock.
    let updates = &sent::<SetTime>(&client)[before..];
    assert_eq!(updates.len(), 8);
    assert!(updates.iter().all(|u| u.clocks.len() == 1));
    let last = updates.last().unwrap();
    assert_eq!(
        (last.clocks[0].total_ticks.0, last.clocks[0].rate),
        (30_000, 0.0)
    );
    assert_eq!(crate::game::level::wrap_time(i64::from(i32::MAX) + 5), 5);
}

#[test]
fn world_spawn_is_normalized_broadcast_and_saved() {
    let (mut state, storage, rx) = state(2);
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    let before = sent::<SetDefaultSpawnPosition>(&client).len();
    let spawn = state.set_world_spawn(LevelId::OVERWORLD, BlockPos::new(5, 70, -3), 270.0, 100.0);
    assert_eq!((spawn.yaw, spawn.pitch), (-90.0, 90.0));
    assert_eq!(state.world_spawn(), spawn);
    // Unchanged: nothing is sent.
    state.set_world_spawn(LevelId::OVERWORLD, BlockPos::new(5, 70, -3), -90.0, 90.0);
    let packets = sent::<SetDefaultSpawnPosition>(&client);
    assert_eq!(packets.len(), before + 1);
    assert_eq!(packets.last().unwrap().pos, BlockPos::new(5, 70, -3));
    assert_eq!(state.seed(), 5);
    state.save_level();
    storage.complete_all();
    let saved = storage.level().unwrap();
    assert_eq!(saved.spawn, Some(spawn));
}

/// The game times of the `set_time` packets without clocks (the periodic ones).
fn synced_times(client: &Recorder) -> Vec<i64> {
    sent::<SetTime>(client)
        .iter()
        .filter(|packet| packet.clocks.is_empty())
        .map(|packet| packet.game_time)
        .collect()
}

/// `forceGameTimeSynchronization`: every 20 server ticks every player, whatever its level,
/// gets the game time the tick starts with, without clocks; a freeze stops the game time, not
/// the packets, and a sprint changes nothing.
#[test]
fn the_game_time_is_sent_every_20_server_ticks() {
    use super::levels::{run, state_with_levels, three_levels};
    use crate::game::player::{LevelChange, LevelTransition};
    use plank_ports::LevelId;

    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    let bea = join(&mut state, &storage, &rx, 2, "Bea");
    let nether = LevelTransition::new(
        LevelId::NETHER,
        plank_types::Vec3::new(8.5, 70.0, 8.5),
        0.0,
        0.0,
    );
    assert_eq!(state.change_level(2, nether), LevelChange::Moved);
    let mut expected = Vec::new();
    let mut ticks = |state: &mut ServerState, count: usize| {
        for client in [&alex, &bea] {
            client.0.lock().unwrap().clear();
        }
        expected.clear();
        for _ in 0..count {
            if (state.tick_count + 1).is_multiple_of(20) {
                expected.push(state.game_time());
            }
            run(state, &storage, &rx, 1);
        }
        assert_eq!(synced_times(&alex), expected);
        // Bea is in the nether, whose stored game time is the overworld's plus 5000
        // (`three_levels`); both counters tick together, so hers keep the distance.
        let bea_expected: Vec<i64> = expected.iter().map(|time| time + 5_000).collect();
        assert_eq!(synced_times(&bea), bea_expected);
        expected.clone()
    };

    let running = ticks(&mut state, 100);
    assert_eq!(running.len(), 5);
    assert!(running.windows(2).all(|w| w[1] - w[0] == 20), "{running:?}");
    assert_eq!(state.player_level(2), Some(LevelId::NETHER));

    state.tick_freeze(true);
    let frozen = ticks(&mut state, 60);
    assert_eq!(frozen, [state.game_time(); 3]);

    state.tick_freeze(false);
    state.console_command("tick sprint 40");
    assert!(state.tick_rate().is_sprinting());
    let sprinting = ticks(&mut state, 40);
    assert_eq!(sprinting.len(), 2);
    assert_eq!(sprinting[1] - sprinting[0], 20);
}

// --- the game rules screen's packet ---------------------------------------------------------

/// The `commands.gamerule.set` system chats sent to `client`, in order (the join message and
/// other chats are not part of what a game rule change sends).
fn game_rule_chats(client: &Recorder) -> Vec<play::SystemChat> {
    sent::<play::SystemChat>(client)
        .into_iter()
        .filter(|chat| {
            matches!(
                &chat.content.content,
                plank_types::text::Content::Translatable { key, .. }
                    if key == "commands.gamerule.set"
            )
        })
        .collect()
}

fn game_rule_entry(rule: &str, value: &str) -> play::GameRuleEntry {
    play::GameRuleEntry {
        game_rule: plank_types::Identifier::parse(rule).unwrap(),
        value: value.to_owned(),
    }
}

#[test]
fn a_gamemasters_game_rule_change_is_applied_and_announced() {
    let (mut state, storage, rx) = state(2);
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    state
        .admin
        .op(plank_ports::NameAndId::of(&GameProfile::offline("Alex")));
    state.handle_packet(
        1,
        play::Serverbound::SetGameRule(play::SetGameRule {
            entries: vec![
                game_rule_entry("minecraft:keep_inventory", "true"),
                game_rule_entry("minecraft:random_tick_speed", "5"),
            ],
        }),
    );
    assert!(state.game_rule_bool("keep_inventory"));
    assert_eq!(state.game_rule_int("random_tick_speed"), Some(5));
    assert_eq!(
        game_rule_chats(&client),
        [
            play::SystemChat {
                content: TextComponent::translatable(
                    "commands.gamerule.set",
                    vec![
                        TextComponent::text("keep_inventory"),
                        TextComponent::text("true")
                    ]
                ),
                overlay: false,
            },
            play::SystemChat {
                content: TextComponent::translatable(
                    "commands.gamerule.set",
                    vec![
                        TextComponent::text("random_tick_speed"),
                        TextComponent::text("5")
                    ]
                ),
                overlay: false,
            },
        ]
    );
}

#[test]
fn a_game_rule_change_of_a_non_gamemaster_is_refused() {
    let (mut state, storage, rx) = state(2);
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    state.handle_packet(
        1,
        play::Serverbound::SetGameRule(play::SetGameRule {
            entries: vec![game_rule_entry("minecraft:keep_inventory", "true")],
        }),
    );
    assert!(!state.game_rule_bool("keep_inventory"));
    assert!(game_rule_chats(&client).is_empty());
}

#[test]
fn an_unchanged_game_rule_value_from_the_screen_is_applied_and_announced_again() {
    let (mut state, storage, rx) = state(2);
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    state
        .admin
        .op(plank_ports::NameAndId::of(&GameProfile::offline("Alex")));
    // `send_command_feedback` is on by default: the command would refuse it as unchanged.
    state.handle_packet(
        1,
        play::Serverbound::SetGameRule(play::SetGameRule {
            entries: vec![game_rule_entry("minecraft:send_command_feedback", "true")],
        }),
    );
    assert!(state.game_rule_bool("send_command_feedback"));
    assert_eq!(game_rule_chats(&client).len(), 1);
}

#[test]
fn an_unparsable_or_unknown_game_rule_entry_changes_nothing() {
    let (mut state, storage, rx) = state(2);
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    state
        .admin
        .op(plank_ports::NameAndId::of(&GameProfile::offline("Alex")));
    state.handle_packet(
        1,
        play::Serverbound::SetGameRule(play::SetGameRule {
            entries: vec![
                game_rule_entry("minecraft:keep_inventory", "not a bool"),
                game_rule_entry("minecraft:no_such_rule", "true"),
            ],
        }),
    );
    assert!(!state.game_rule_bool("keep_inventory"));
    assert!(game_rule_chats(&client).is_empty());
}

#[test]
fn a_gamemaster_asking_gets_every_game_rule_with_its_current_value() {
    let (mut state, storage, rx) = state(2);
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    let request = || {
        play::Serverbound::ClientCommand(play::ClientCommand {
            action: play::ClientCommandAction::RequestGameruleValues,
        })
    };
    state.handle_packet(1, request());
    assert!(
        sent::<play::GameRuleValues>(&client).is_empty(),
        "not an operator"
    );

    state
        .admin
        .op(plank_ports::NameAndId::of(&GameProfile::offline("Alex")));
    state.handle_packet(
        1,
        play::Serverbound::SetGameRule(play::SetGameRule {
            entries: vec![game_rule_entry("minecraft:keep_inventory", "true")],
        }),
    );
    state.handle_packet(1, request());
    let answers = sent::<play::GameRuleValues>(&client);
    assert_eq!(answers.len(), 1);
    let values = &answers[0].values;
    assert_eq!(values.len(), state.world.level_state.rules().iter().count());
    assert!(values.contains(&game_rule_entry("minecraft:keep_inventory", "true")));
    assert!(values.contains(&game_rule_entry("minecraft:random_tick_speed", "3")));
}

/// Each level's stored monster spawning flag, the parked levels first and the one worked on
/// last.
fn monster_flags(state: &mut ServerState) -> Vec<bool> {
    state
        .all_block_changes_mut()
        .iter()
        .map(|changes| changes.context.spawning_monsters)
        .collect()
}

/// The official server recomputes a level's flag from `spawn_mobs` and `spawn_monsters` only
/// when the level loads, its difficulty is set or `spawn_monsters` changes.
#[test]
fn the_monster_spawning_flag_is_refreshed_only_at_the_official_moments() {
    let others = [LevelId::NETHER, LevelId::END];
    let (mut state, _storage, _rx) =
        super::levels::state_with_levels(super::levels::three_levels(), &others);
    assert_eq!(monster_flags(&mut state), [true; 3], "loaded with both on");

    state.console_command("gamerule spawn_mobs false");
    assert_eq!(
        monster_flags(&mut state),
        [true; 3],
        "spawn_mobs: no refresh"
    );
    state.console_command("gamerule spawn_monsters false");
    assert_eq!(monster_flags(&mut state), [false; 3]);
    state.console_command("gamerule spawn_monsters true");
    assert_eq!(monster_flags(&mut state), [false; 3], "spawn_mobs is off");
    state.console_command("gamerule spawn_mobs true");
    assert_eq!(
        monster_flags(&mut state),
        [false; 3],
        "spawn_mobs: no refresh"
    );
    // A difficulty change refreshes the flag of its own level.
    state.console_command("difficulty hard");
    assert_eq!(monster_flags(&mut state), [false, false, true]);
}

#[test]
fn a_level_loaded_with_spawn_mobs_off_keeps_its_monster_flag_off() {
    let mut world = super::levels::three_levels();
    world.game_rules = vec![("spawn_mobs".to_owned(), GameRuleSetting::Bool(false))];
    let (mut state, _storage, _rx) =
        super::levels::state_with_levels(world, &[LevelId::NETHER, LevelId::END]);
    assert_eq!(monster_flags(&mut state), [false; 3]);
    state.console_command("gamerule spawn_mobs true");
    assert_eq!(monster_flags(&mut state), [false; 3]);
}
