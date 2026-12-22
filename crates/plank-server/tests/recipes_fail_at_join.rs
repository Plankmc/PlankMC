//! The first join of a server whose recipes cannot be built.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod bad_game_data;

#[test]
fn a_join_that_cannot_build_the_recipes_stops_the_server() {
    bad_game_data::one_join_after(|version, entries| {
        drop(plank_data::recipes::take_recipes(version));
        assert!(plank_data::recipes::install_recipes(version, entries));
    });
}
