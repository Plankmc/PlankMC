//! A server whose loot tables do not decode: the start stops, naming the table.
//!
//! Its own test binary, because the invented table stays installed for the process.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use plank_data::loot::{BLOCK_TABLES, PackedTables};
use plank_data::packed::pack_entries;
use plank_testkit::harness::{TempWorld, launch_config_with, reference_settings, reference_world};

#[test]
fn a_loot_table_that_does_not_decode_stops_the_start() {
    let world = TempWorld::empty().unwrap();
    let config = reference_world(world.path());
    let config = launch_config_with(
        &world,
        reference_settings(),
        config,
        None,
        plank_config::PlankConfig::default(),
    )
    .unwrap();
    // The first install wins, so this invented block stands in for the jar's.
    let tables = pack_entries([(
        "minecraft:blocks/stone".to_owned(),
        r#"{"type":"minecraft:block","pools":[{"rolls":1}]}"#.to_owned(),
    )])
    .unwrap();
    let predicates = pack_entries(Vec::new()).unwrap();
    assert!(BLOCK_TABLES.install(
        config.plank.world.game_version,
        PackedTables { tables, predicates }
    ));

    let error = plank_server::launch(config)
        .err()
        .expect("the server does not start");
    let message = format!("{error:#}");
    assert!(message.contains("validating the loot"), "{message}");
    assert!(message.contains("minecraft:blocks/stone"), "{message}");
}
