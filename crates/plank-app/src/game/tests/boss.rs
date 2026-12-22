//! M11c2 BB: the boss bar seam through the game loop: the owner reconciles a bar's viewers
//! with the players it reaches, the bar's changes become `boss_event` packets, players that
//! leave the range, change level or disconnect are dropped, and the entity outbox carries a
//! stored mob's bar operations to its player.

use plank_game::entity::boss_bar::{
    BossBarColor, BossBarOperation, BossBarOverlay, PlayerId, ServerBossEvent,
};
use plank_game::entity::events::EntityEvent;
use plank_ports::LevelId;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{BossEvent, BossEventOperation};
use plank_types::{TextComponent, Vec3};

use super::levels::{run, saved_in, state_with_levels, three_levels};
use super::*;
use crate::game::boss::BossTracker;
use crate::game::player::{LevelChange, LevelTransition, Player};

const BAR: u128 = 0x1234;

fn event() -> ServerBossEvent {
    ServerBossEvent::new(
        BAR,
        TextComponent::text("Wither"),
        BossBarColor::Purple,
        BossBarOverlay::Progress,
    )
}

/// Every `boss_event` body the recorder saw, decoded.
fn bars(recorder: &Recorder) -> Vec<BossEvent> {
    recorder
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            Outbound::Packet(bytes) if packet_id(bytes) == Some(cb::BOSS_EVENT) => {
                let mut body: &[u8] = bytes;
                VarInt::decode(&mut body).ok()?;
                plank_protocol::decode_exact::<BossEvent>(body).ok()
            }
            _ => None,
        })
        .collect()
}

fn clear(recorder: &Recorder) {
    recorder.0.lock().unwrap().clear();
}

fn entity_id(state: &ServerState, connection: ConnectionId) -> PlayerId {
    state.players[&connection].entity_id()
}

/// A player's id and connection for the two- and three-player tests.
fn ids(state: &ServerState) -> Vec<PlayerId> {
    let mut ids: Vec<PlayerId> = state.players.values().map(Player::entity_id).collect();
    ids.sort_unstable();
    ids
}

#[test]
fn a_bar_adds_updates_and_removes_its_players() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    storage.script_player(uuid_of("Alex"), saved_in(1));
    storage.script_player(uuid_of("Bea"), saved_in(1));
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    let bea = join(&mut state, &storage, &rx, 2, "Bea");
    run(&mut state, &storage, &rx, 2);
    clear(&alex);
    clear(&bea);

    let tracker = BossTracker;
    let mut bar = event();
    let players = ids(&state);
    tracker.update(&mut bar, &players, &mut state.players);
    let expected_add = BossEventOperation::Add {
        name: TextComponent::text("Wither"),
        progress: 1.0,
        color: plank_protocol::packets::play::BossBarColor::Purple,
        overlay: plank_protocol::packets::play::BossBarOverlay::Progress,
        darken_screen: false,
        play_boss_music: false,
        create_world_fog: false,
    };
    for recorder in [&alex, &bea] {
        assert_eq!(
            bars(recorder),
            [BossEvent {
                id: Uuid::from_u128(BAR),
                operation: expected_add.clone(),
            }]
        );
    }

    // A progress change reaches both; the same value again sends nothing.
    bar.set_progress(0.5);
    tracker.update(&mut bar, &players, &mut state.players);
    bar.set_progress(0.5);
    tracker.update(&mut bar, &players, &mut state.players);
    for recorder in [&alex, &bea] {
        let all = bars(recorder);
        assert_eq!(all.len(), 2, "add then one update");
        assert_eq!(all[1].operation, BossEventOperation::UpdateProgress(0.5));
    }
    clear(&alex);
    clear(&bea);

    // Only Alex is reached now: Bea gets a remove, Alex nothing.
    let alex_id = entity_id(&state, 1);
    tracker.update(&mut bar, &[alex_id], &mut state.players);
    assert!(bars(&alex).is_empty());
    assert_eq!(bars(&bea), [BossEvent::remove(Uuid::from_u128(BAR))]);
    assert_eq!(bar.players(), [alex_id]);

    // The style and the flags of the remaining bar.
    clear(&alex);
    bar.set_color(BossBarColor::Red);
    bar.set_overlay(BossBarOverlay::Notched10);
    bar.set_darken_screen(true);
    tracker.update(&mut bar, &[alex_id], &mut state.players);
    let operations: Vec<BossEventOperation> =
        bars(&alex).into_iter().map(|b| b.operation).collect();
    assert_eq!(
        operations,
        [
            BossEventOperation::UpdateStyle {
                color: plank_protocol::packets::play::BossBarColor::Red,
                overlay: plank_protocol::packets::play::BossBarOverlay::Progress,
            },
            BossEventOperation::UpdateStyle {
                color: plank_protocol::packets::play::BossBarColor::Red,
                overlay: plank_protocol::packets::play::BossBarOverlay::Notched10,
            },
            BossEventOperation::UpdateProperties {
                darken_screen: true,
                play_boss_music: false,
                create_world_fog: false,
            },
        ]
    );
}

#[test]
fn players_who_change_level_or_disconnect_are_dropped() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    storage.script_player(uuid_of("Alex"), saved_in(1));
    storage.script_player(uuid_of("Bea"), saved_in(1));
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    let bea = join(&mut state, &storage, &rx, 2, "Bea");
    run(&mut state, &storage, &rx, 2);
    clear(&alex);
    clear(&bea);

    let tracker = BossTracker;
    let mut bar = event();
    tracker.update(&mut bar, &ids(&state), &mut state.players);
    assert_eq!(bar.players().len(), 2);
    clear(&alex);
    clear(&bea);

    // Bea changes level: a dimension-wide bar of the overworld no longer reaches her, and
    // the remove is sent to her connection wherever she is.
    let transition = LevelTransition::new(LevelId::NETHER, Vec3::new(8.5, 70.0, -3.5), 0.0, 0.0);
    assert_eq!(state.change_level(2, transition), LevelChange::Moved);
    assert_eq!(state.player_level(2), Some(LevelId::NETHER));
    let overworld: Vec<PlayerId> = state
        .players
        .values()
        .filter(|player| player.level() == LevelId::OVERWORLD)
        .map(Player::entity_id)
        .collect();
    tracker.update(&mut bar, &overworld, &mut state.players);
    assert_eq!(bars(&bea), [BossEvent::remove(Uuid::from_u128(BAR))]);
    assert!(bars(&alex).is_empty());
    assert_eq!(bar.players(), overworld);

    // Alex disconnects: the bar forgets it silently (nothing can be sent to it).
    clear(&alex);
    let alex_id = entity_id(&state, 1);
    state.handle(Inbound::Leave { connection: 1 }, Instant::now());
    assert!(!state.players.contains_key(&1));
    // The owner's list is stale: it still names the gone player.
    tracker.update(&mut bar, &[alex_id], &mut state.players);
    assert!(bar.players().is_empty());
    assert!(bars(&alex).is_empty());
}

#[test]
fn a_joining_player_gets_the_custom_bars_that_saved_its_uuid() {
    use plank_game::entity::boss_bar::CustomBossBar;
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    storage.script_player(uuid_of("Alex"), saved_in(1));
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 2);
    clear(&alex);

    let mut bar = CustomBossBar::new(
        BAR,
        TextComponent::text("Custom"),
        BossBarColor::White,
        BossBarOverlay::Progress,
    );
    // The saved audience names Alex's UUID: the join pairs it with Alex's entity.
    bar.players.insert(state.players[&1].uuid().as_u128());
    state.custom_bossbars.insert("test:bar".to_owned(), bar);
    state.show_custom_bossbars(1);
    let sent = bars(&alex);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].id, Uuid::from_u128(BAR));
    assert!(matches!(
        sent[0].operation,
        BossEventOperation::Add { progress, .. } if progress == 0.0
    ));
}

#[test]
fn a_mobs_bar_operations_travel_through_the_entity_outbox() {
    let (mut state, storage, rx) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    storage.script_player(uuid_of("Alex"), saved_in(1));
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    run(&mut state, &storage, &rx, 2);
    clear(&alex);

    let alex_id = entity_id(&state, 1);
    let mut bar = event();
    bar.add_player(alex_id);
    bar.set_progress(0.25);
    for update in bar.drain() {
        state
            .block_changes
            .context
            .events
            .entities
            .push(EntityEvent::BossBar(Box::new(update)));
    }
    state.drain_entity_events();
    let all = bars(&alex);
    assert_eq!(all.len(), 2);
    assert!(matches!(all[0].operation, BossEventOperation::Add { .. }));
    assert_eq!(all[1].operation, BossEventOperation::UpdateProgress(0.25));

    // The bar operation of a player that is not there is dropped.
    state
        .block_changes
        .context
        .events
        .entities
        .push(EntityEvent::BossBar(Box::new(
            plank_game::entity::boss_bar::BossBarUpdate {
                id: BAR,
                player: 9999,
                operation: BossBarOperation::Remove,
            },
        )));
    state.drain_entity_events();
    assert_eq!(bars(&alex).len(), 2);
}
