//! A first build of the recipes, the advancements or the loot that fails: every later call names the
//! entry that failed. Its own test binary, because a failed build stays for the process.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use plank_data::GameVersion;
use plank_data::loot::{BLOCK_TABLES, OTHER_TABLES, PackedTables};
use plank_game::advancement::AdvancementManager;
use plank_game::loot::installed::{try_block_tables, try_entity_tables, validate_installed};
use plank_game::recipe::{try_manager_of, validate_recipes};

/// An invented entry no decoder accepts.
fn bad_entry() -> Vec<(String, String)> {
    vec![(
        "plank:invented".to_owned(),
        r#"{"type":"plank:no_such_type"}"#.to_owned(),
    )]
}

#[test]
fn later_calls_name_the_entry_that_failed_the_recipes() {
    let version = GameVersion::V26_3;
    assert!(plank_data::recipes::install_recipes(version, bad_entry()));
    let first = try_manager_of(version).unwrap_err();
    assert!(first.contains("plank:invented"), "{first}");
    assert_eq!(try_manager_of(version).unwrap_err(), first);
    assert_eq!(validate_recipes(version).unwrap_err(), first);
}

#[test]
fn later_calls_name_the_entry_that_failed_the_advancements() {
    let version = GameVersion::V26_4;
    assert!(plank_data::advancements::install_advancements(
        version,
        bad_entry()
    ));
    let first = AdvancementManager::try_of(version).unwrap_err();
    assert!(first.contains("plank:invented"), "{first}");
    assert_eq!(AdvancementManager::try_of(version).unwrap_err(), first);
    assert_eq!(
        AdvancementManager::validate_installed(version).unwrap_err(),
        first
    );
}

/// One invented table no decoder accepts, under `id`.
fn bad_table(id: &str) -> PackedTables {
    let pack = |entries: Vec<(String, String)>| plank_data::packed::pack_entries(entries).unwrap();
    PackedTables {
        tables: pack(vec![(
            id.to_owned(),
            r#"{"type":"minecraft:block","pools":[{"rolls":1}]}"#.to_owned(),
        )]),
        predicates: pack(Vec::new()),
    }
}

#[test]
fn later_calls_name_the_table_that_failed_the_loot() {
    let version = GameVersion::V26_3;
    // Nothing installed is an error that is not kept.
    let missing = try_block_tables(version).unwrap_err();
    assert!(missing.contains("before it was installed"), "{missing}");

    assert!(BLOCK_TABLES.install(version, bad_table("minecraft:blocks/stone")));
    let first = try_block_tables(version).unwrap_err();
    assert!(first.contains("minecraft:blocks/stone"), "{first}");
    assert_eq!(try_block_tables(version).unwrap_err(), first);
    assert_eq!(validate_installed(version).unwrap_err(), first);

    let version = GameVersion::V26_4;
    assert!(OTHER_TABLES.install(version, bad_table("minecraft:gameplay/invented")));
    let first = try_entity_tables(version).unwrap_err();
    assert!(first.contains("minecraft:gameplay/invented"), "{first}");
    assert_eq!(try_entity_tables(version).unwrap_err(), first);
}
