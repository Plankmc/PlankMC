//! A first build of the recipes or the advancements that fails: every later call names the
//! entry that failed. Its own test binary, because a failed build stays for the process.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use plank_data::GameVersion;
use plank_game::advancement::AdvancementManager;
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
