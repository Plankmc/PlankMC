//! The first join of a server whose advancements cannot be built.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod bad_game_data;

#[test]
fn a_join_that_cannot_build_the_advancements_stops_the_server() {
    bad_game_data::one_join_after(|version, entries| {
        drop(plank_data::advancements::take_advancements(version));
        assert!(plank_data::advancements::install_advancements(
            version, entries
        ));
    });
}
