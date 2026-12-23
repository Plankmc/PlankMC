//! A potent sulfur geyser's effect on players.

use super::super::ServerState;

/// Lifts the player `target` standing in an erupting geyser: see
/// [`super::super::player::Player::lift_in_geyser`].
pub(super) fn launch_player(state: &mut ServerState, target: i32, launch: bool, max_motion_y: f64) {
    let Some(connection) = state.connection_of(target) else {
        return;
    };
    if let Some(player) = state.players.get_mut(&connection) {
        player.lift_in_geyser(launch, max_motion_y);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use plank_protocol::ids::play::clientbound as cb;
    use plank_types::Vec3;

    use super::super::tests::{packets, ready};
    use super::*;

    #[test]
    fn a_geyser_lifts_the_server_side_motion_without_a_velocity_packet() {
        let (mut state, _storage, _channel, recorder) = ready(|_| {});
        let id = state.players[&1].entity_id();
        let max = 0.5;
        let motion_y = |state: &ServerState| state.players[&1].body_motion().y;
        let fall = |state: &mut ServerState| {
            let living = state.players.get_mut(&1).unwrap().living_mut();
            living.fall_distance = 5.0;
        };

        // A flying or riding player only loses its accumulated fall.
        fall(&mut state);
        let before = motion_y(&state);
        launch_player(&mut state, id, false, max);
        assert_eq!(motion_y(&state), before);
        assert_eq!(state.players[&1].living().fall_distance, 1.0);

        fall(&mut state);
        launch_player(&mut state, id, true, max);
        assert_eq!(motion_y(&state), before + f64::from(0.2_f32));
        assert_eq!(state.players[&1].living().fall_distance, 1.0);

        state.tick(Instant::now());
        let kinds: Vec<i32> = packets(&recorder).iter().map(|(kind, _)| *kind).collect();
        assert!(!kinds.contains(&cb::SET_ENTITY_MOTION), "{kinds:?}");

        // At the limit the motion stays.
        state.push_player(id, Vec3::new(0.0, max - motion_y(&state), 0.0));
        let before = motion_y(&state);
        launch_player(&mut state, id, true, max);
        assert_eq!(motion_y(&state), before);
    }
}
