//! The keys a player's living state owns, through a real save and load.

use plank_game::living::{LivingState, WaypointIcon};
use plank_types::Vec3;

use super::levels::run;
use super::*;

const KEYS: [&str; 3] = [
    "entered_nether_pos",
    "last_explosion_impact_pos",
    "locator_bar_icon",
];

/// Lets `change` edit Alex's living state, saves them by leaving and returns the stored
/// document's living state after checking which keys it holds.
fn save_and_load(
    state: &mut ServerState,
    storage: &MemoryStorage,
    channel: &Channel,
    change: impl FnOnce(&mut LivingState),
    present: bool,
) -> LivingState {
    change(state.players.get_mut(&1).unwrap().living_mut());
    state.handle(Inbound::Leave { connection: 1 }, Instant::now());
    run(state, storage, channel, 1);
    let saved = storage.player(uuid_of("Alex")).unwrap();
    let raw = saved.raw.unwrap();
    for key in KEYS {
        assert_eq!(raw.contains_key(key), present, "{key}");
    }
    request_join(state, 1, "Alex");
    pump(state, storage, channel);
    state.players.get(&1).unwrap().living().clone()
}

#[test]
fn living_values_set_and_taken_back_survive_a_save_and_load() {
    let (mut state, storage, rx) = state(2);
    join(&mut state, &storage, &rx, 1, "Alex");
    let entered = Vec3::new(1.5, 70.0, -3.5);
    let blast = Vec3::new(8.0, 64.0, 8.0);
    let icon = WaypointIcon {
        color: Some(0x00ff_0000),
        ..WaypointIcon::default()
    };
    let expected = icon.clone();
    let loaded = save_and_load(
        &mut state,
        &storage,
        &rx,
        |living| {
            living.entered_nether_position = Some(entered);
            living.current_explosion_impact_pos = Some(blast);
            living.waypoint_icon = icon;
        },
        true,
    );
    assert_eq!(loaded.entered_nether_position, Some(entered));
    assert_eq!(loaded.current_explosion_impact_pos, Some(blast));
    assert_eq!(loaded.waypoint_icon, expected);
    let loaded = save_and_load(
        &mut state,
        &storage,
        &rx,
        |living| {
            living.entered_nether_position = None;
            living.current_explosion_impact_pos = None;
            living.waypoint_icon = WaypointIcon::default();
        },
        false,
    );
    assert_eq!(loaded.entered_nether_position, None);
    assert_eq!(loaded.current_explosion_impact_pos, None);
    assert!(!loaded.waypoint_icon.has_data());
}
