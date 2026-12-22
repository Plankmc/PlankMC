//! The shared game event helpers: the player post and the capture.

use plank_game::entity::EntityRef;
use plank_game::world::game_event::GameEvent;
use plank_protocol::packets::play;

use super::*;

/// A server with player 1 (Alex) placed and loaded.
pub(super) fn ready() -> (ServerState, Arc<MemoryStorage>, Channel, Recorder) {
    let (mut state, storage, channel) = state(2);
    let recorder = join(&mut state, &storage, &channel, 1, "Alex");
    state.tick(Instant::now());
    pump(&mut state, &storage, &channel);
    state.tick(Instant::now());
    state.handle_packet(1, play::Serverbound::PlayerLoaded(play::PlayerLoaded));
    (state, storage, channel, recorder)
}

#[test]
fn a_player_post_is_captured_with_the_player_facts() {
    let (mut state, _storage, _channel, _recorder) = ready();
    let feet = state.players[&1].pos();
    let source = Some(EntityRef::Player(state.players[&1].entity_id()));
    state.capture_game_events(feet);
    let stone = plank_data::blocks::default_state("minecraft:stone").expect("stone");

    state
        .players
        .get_mut(&1)
        .expect("player")
        .set_movement_pose(true, false);
    state.post_player_game_event(1, GameEvent::BLOCK_CHANGE, feet, Some(stone));
    let posts = state.take_captured_game_events();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(posts[0].event, GameEvent::BLOCK_CHANGE);
    assert_eq!(posts[0].origin, feet);
    assert_eq!(posts[0].context.source, source);
    assert_eq!(posts[0].context.affected_state, Some(stone));
    assert!(posts[0].context.source_flags.stepping_carefully);
    assert!(!posts[0].context.source_flags.spectator);

    state
        .players
        .get_mut(&1)
        .expect("player")
        .change_game_mode(plank_types::GameMode::Spectator);
    state.post_player_game_event(1, GameEvent::EQUIP, feet, None);
    state.post_player_game_event(2, GameEvent::EQUIP, feet, None);
    let posts = state.take_captured_game_events();
    assert_eq!(posts.len(), 1, "no player behind connection 2: {posts:?}");
    assert!(posts[0].context.source_flags.spectator);
    assert_eq!(posts[0].context.affected_state, None);
    assert!(state.take_captured_game_events().is_empty());
}
