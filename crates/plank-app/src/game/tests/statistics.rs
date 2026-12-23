//! Statistics through the game loop: every award, wherever it is made, reaches the
//! scoreboard objective that watches the statistic (`ServerPlayer.awardStat`).

use plank_game::entity::item::SpawnSpec;
use plank_game::living::damage::DamageSource;
use plank_game::stat::{StatKey, StatKind, custom};
use plank_game::world::BlockWorld;
use plank_items::{ItemId, ItemStack};
use plank_ports::ConnectionId;

use super::*;

/// A joined player with the chunks around spawn loaded; the counters start empty.
fn fixture() -> (ServerState, Arc<MemoryStorage>, Channel, ConnectionId) {
    let (mut state, storage, channel) = state(2);
    join(&mut state, &storage, &channel, 1, "Alex");
    (state, storage, channel, 1)
}

fn objective(state: &mut ServerState, name: &str, criteria: &str) {
    state.console_command(&format!("scoreboard objectives add {name} {criteria}"));
}

fn score(state: &ServerState, name: &str, holder: &str) -> i32 {
    state
        .scoreboard
        .board
        .score(name, holder)
        .map_or(0, |score| score.value)
}

fn tick(state: &mut ServerState, storage: &MemoryStorage, channel: &Channel) {
    state.tick(Instant::now());
    pump(state, storage, channel);
}

fn item(name: &str) -> ItemId {
    ItemId::from_name(name).unwrap()
}

/// Every award the game makes outside the world's award queue still reaches the objectives:
/// the tick's time statistics, a mob kill, a pickup, a drop, a craft, the death and its
/// resets, and the leave at the quit.
#[test]
#[allow(clippy::too_many_lines, reason = "one scripted session, step by step")]
fn every_statistic_award_reaches_its_objective() {
    let (mut state, storage, channel, connection) = fixture();
    let checks: Vec<(&str, &str, StatKey)> = vec![
        (
            "playtime",
            "minecraft.custom:minecraft.play_time",
            StatKey::custom(custom::PLAY_TIME),
        ),
        (
            "kills",
            "minecraft.killed:minecraft.zombie",
            StatKey::new(StatKind::Killed, "minecraft:zombie"),
        ),
        (
            "mobkills",
            "minecraft.custom:minecraft.mob_kills",
            StatKey::custom(custom::MOB_KILLS),
        ),
        (
            "deaths",
            "minecraft.custom:minecraft.deaths",
            StatKey::custom(custom::DEATHS),
        ),
        (
            "tsd",
            "minecraft.custom:minecraft.time_since_death",
            StatKey::custom(custom::TIME_SINCE_DEATH),
        ),
        (
            "tsr",
            "minecraft.custom:minecraft.time_since_rest",
            StatKey::custom(custom::TIME_SINCE_REST),
        ),
        (
            "picked",
            "minecraft.picked_up:minecraft.stone",
            StatKey::new(StatKind::PickedUp, "minecraft:stone"),
        ),
        (
            "dropped",
            "minecraft.dropped:minecraft.stone",
            StatKey::new(StatKind::Dropped, "minecraft:stone"),
        ),
        (
            "drop",
            "minecraft.custom:minecraft.drop",
            StatKey::custom(custom::DROP),
        ),
        (
            "crafted",
            "minecraft.crafted:minecraft.oak_planks",
            StatKey::new(StatKind::Crafted, "minecraft:oak_planks"),
        ),
    ];
    for (name, criteria, _) in &checks {
        objective(&mut state, name, criteria);
    }
    tick(&mut state, &storage, &channel);
    tick(&mut state, &storage, &channel);
    assert!(state.players[&connection].is_chunk_sent(ChunkPos::new(0, 0)));
    state.handle_packet(
        connection,
        plank_protocol::packets::play::Serverbound::PlayerLoaded(
            plank_protocol::packets::play::PlayerLoaded,
        ),
    );
    for _ in 0..3 {
        tick(&mut state, &storage, &channel);
    }
    assert!(score(&state, "playtime", "Alex") >= 1, "play time");
    assert!(score(&state, "tsd", "Alex") >= 1, "time since death");
    assert!(score(&state, "tsr", "Alex") >= 1, "time since rest");

    // Sneaking counts one tick of sneak_time (`doTick`'s CROUCH_TIME).
    objective(&mut state, "sneak", "minecraft.custom:minecraft.sneak_time");
    state
        .players
        .get_mut(&connection)
        .unwrap()
        .set_movement_pose(true, false);
    tick(&mut state, &storage, &channel);
    state
        .players
        .get_mut(&connection)
        .unwrap()
        .set_movement_pose(false, false);
    assert!(score(&state, "sneak", "Alex") >= 1, "sneak time");

    // A mob killed by the player: the typed killed stat and mob kills.
    let player = state.players[&connection].entity_id();
    let at = state.players[&connection].pos();
    let source = DamageSource {
        kind: "minecraft:player_attack".to_owned(),
        direct: Some(plank_game::entity::EntityRef::Player(player)),
        causing: Some(plank_game::entity::EntityRef::Player(player)),
        position: None,
    };
    state.player_killed_mob(player, 0, "minecraft:zombie", at, &source, None, None, None);

    // A picked-up item entity.
    let pos = state.players[&connection].pos();
    let id = state
        .spawn_item(
            ItemStack::of(item("minecraft:stone"), 2),
            &SpawnSpec {
                pos: [pos.x, pos.y, pos.z],
                motion: [0.0; 3],
                pickup_delay: 0,
                thrower: None,
            },
        )
        .expect("the item spawned");
    state.item_mut(id).unwrap().0.no_gravity = true;
    tick(&mut state, &storage, &channel);
    tick(&mut state, &storage, &channel);

    // A dropped stack: the item's dropped stat and the drop count.
    state.drop_from_player(connection, ItemStack::of(item("minecraft:stone"), 3), true);

    // A crafting take: the result slot's award reaches the objective through the tick.
    state
        .players
        .get_mut(&connection)
        .unwrap()
        .recipes_mut()
        .ctx
        .lock()
        .book
        .note_result(ItemStack::of(item("minecraft:oak_planks"), 4));
    tick(&mut state, &storage, &channel);

    // Sleeping in a bed counts sleep_in_bed and resets time since rest.
    objective(
        &mut state,
        "slept",
        "minecraft.custom:minecraft.sleep_in_bed",
    );
    let bed = plank_data::blocks::block("minecraft:red_bed")
        .unwrap()
        .state_with(&[("part", "head"), ("occupied", "false")])
        .unwrap();
    let bed_pos = BlockPos::new(3, -60, 3);
    assert!(state.level_blocks().set_block_default(
        bed_pos,
        bed,
        plank_game::world::flags::UpdateFlags::ALL
    ));
    state.start_sleep(connection, bed_pos);
    assert_eq!(score(&state, "slept", "Alex"), 1, "sleep in bed");
    assert_eq!(score(&state, "tsr", "Alex"), 0, "time since rest reset");
    state.wake_player(connection, false, false);

    // The death: the deaths stat and the resets of the two time counters.
    state.console_command("kill Alex");
    tick(&mut state, &storage, &channel);

    // The counters the game keeps, read before the quit removes the player.
    let counters: Vec<(&str, i32)> = checks
        .iter()
        .map(|(name, _, key)| (*name, state.players[&connection].stats().get(key)))
        .collect();
    // The quit: leave_game, awarded before the save.
    objective(&mut state, "leave", "minecraft.custom:minecraft.leave_game");
    state.handle(Inbound::Leave { connection }, Instant::now());

    // Every check at once: the counter the game kept and the objective that watched it.
    let mut problems = Vec::new();
    for (name, counter) in counters {
        let mirrored = score(&state, name, "Alex");
        if counter != mirrored {
            let criteria = state
                .scoreboard
                .board
                .objective(name)
                .map(|objective| objective.criteria.clone());
            problems.push(format!(
                "{name}: counter {counter}, objective {mirrored}, criteria {criteria:?}"
            ));
        }
    }
    let leave_mirrored = score(&state, "leave", "Alex");
    if leave_mirrored != 1 {
        problems.push(format!("leave: objective {leave_mirrored}, expected 1"));
    }
    assert!(
        problems.is_empty(),
        "awards that did not reach their objective: {problems:?}"
    );
}

/// `ServerPlayer.doTick` awards `TIME_SINCE_REST`, one per awake tick: an objective made
/// after the rest timer already counted starts at 0 and sees 1 on the next tick, not the
/// timer's total (which stays the phantom spawner's value).
#[test]
fn time_since_rest_objectives_count_ticks_not_the_rest_timer() {
    let (mut state, storage, channel, connection) = fixture();
    for _ in 0..5 {
        tick(&mut state, &storage, &channel);
    }
    let rest = state.players[&connection].time_since_rest();
    assert!(rest >= 5, "the rest timer ran: {rest}");
    objective(
        &mut state,
        "tsr",
        "minecraft.custom:minecraft.time_since_rest",
    );
    tick(&mut state, &storage, &channel);
    assert_eq!(score(&state, "tsr", "Alex"), 1, "one tick, not the total");
    assert_eq!(state.players[&connection].time_since_rest(), rest + 1);
}

/// `ServerPlayer.awardStat` with no objective watching the statistic changes no
/// score, so the board stays clean and no `scoreboard.dat` is written for a
/// plain visit (vanilla's `forAllObjectives` touches only the objectives with
/// that criteria, and a score change is what marks the board dirty).
#[test]
fn an_award_without_a_watching_objective_leaves_the_board_clean() {
    let (mut state, storage, channel, connection) = fixture();
    // Discard whatever the join itself changed.
    let _ = state.scoreboard.take_changes();
    for _ in 0..3 {
        tick(&mut state, &storage, &channel);
    }
    assert!(
        state.scoreboard.take_changes().is_none(),
        "the board was marked changed by a statistic no objective watches"
    );
    assert!(
        state.players[&connection]
            .stats()
            .get(&StatKey::custom(custom::PLAY_TIME))
            >= 1,
        "the counter still advances"
    );
}
