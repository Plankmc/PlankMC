//! The advancements read from the official server jar: equality with the
//! committed document while it exists, the start-up validation, the first-use
//! build and its concurrency.
//!
//! Under nextest every test runs in its own process, so the hand-over slots and
//! manager caches these tests look at start empty or freshly installed.

use super::*;
use plank_data::GameVersion;

/// The plain advancements of `version` as the loader reads them from its jar.
fn jar_entries(version: GameVersion) -> Vec<(String, String)> {
    let release = plank_mojang::game_version(version.name()).expect("a listed release");
    plank_mojang::testing::assets_for(release)
        .expect("official server jar")
        .registry_data()
        .expect("registry data")
        .advancements
}

/// A minimal advancement entry of this module's own: one criterion that never fires.
const MINIMAL: &str = r#"{"criteria":{"c":{"trigger":"minecraft:impossible"}}}"#;

/// `MINIMAL` with a parent.
fn child_of(parent: &str) -> String {
    format!(r#"{{"parent":"{parent}","criteria":{{"c":{{"trigger":"minecraft:impossible"}}}}}}"#)
}

/// Replaces the installed block of `version` by one made of `entries` (whatever
/// awaited in the slot is dropped) and returns the start-up validation's verdict.
fn validate_entries(version: GameVersion, entries: &[(&str, String)]) -> Result<(), String> {
    drop(plank_data::advancements::take_advancements(version));
    let packed = entries
        .iter()
        .map(|(id, text)| ((*id).to_owned(), text.clone()))
        .collect();
    assert!(plank_data::advancements::install_advancements(
        version, packed
    ));
    let verdict = AdvancementManager::validate_installed(version);
    drop(plank_data::advancements::take_advancements(version));
    verdict
}

/// The streamed build and the committed document give the same advancements, in
/// the same order, with the same indexes. This test goes with the committed
/// document and is removed together with it.
#[test]
fn jar_advancements_equal_the_committed_document() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for version in plank_data::game_version::ALL {
        let document = crate::embedded::advancements_json(version);
        let committed: Value = serde_json::from_str(document).unwrap();
        let committed = committed.as_object().unwrap();
        let loaded = jar_entries(version);

        // Same ids in the same order, and every entry parses to the same JSON.
        let jar_ids: Vec<&str> = loaded.iter().map(|(id, _)| id.as_str()).collect();
        let doc_ids: Vec<&str> = committed.keys().map(String::as_str).collect();
        assert_eq!(jar_ids, doc_ids, "{version}: ids and order");
        for (id, text) in &loaded {
            let value: Value = serde_json::from_str(text).unwrap();
            assert_eq!(value, committed[id], "{version}: {id}");
        }

        // The managers are equal field by field.
        let from_document = plank_data::game_data::with_version(version, || {
            AdvancementManager::from_json(document).unwrap()
        });
        let block = plank_data::packed::pack_entries(loaded).unwrap();
        let from_jar = plank_data::game_data::with_version(version, || {
            AdvancementManager::from_block(&block).unwrap()
        });
        assert_managers_equal(version, &from_document, &from_jar);
    }
}

/// Every field of two managers, hash maps compared as maps.
fn assert_managers_equal(version: GameVersion, a: &AdvancementManager, b: &AdvancementManager) {
    assert_eq!(a.entries.len(), b.entries.len(), "{version}: entries");
    for (index, (x, y)) in a.entries.iter().zip(&b.entries).enumerate() {
        let id = &x.id;
        assert_eq!(x.id, y.id, "{version}: id of {index}");
        assert_eq!(x.parent, y.parent, "{version}: parent of {id}");
        assert_eq!(x.children, y.children, "{version}: children of {id}");
        assert_eq!(x.root, y.root, "{version}: root of {id}");
        assert_eq!(x.display, y.display, "{version}: display of {id}");
        assert_eq!(x.rewards, y.rewards, "{version}: rewards of {id}");
        // Criteria with their order, names, triggers and conditions.
        assert_eq!(x.criteria, y.criteria, "{version}: criteria of {id}");
        assert_eq!(
            x.requirements, y.requirements,
            "{version}: requirements of {id}"
        );
        assert_eq!(
            x.sends_telemetry_event, y.sends_telemetry_event,
            "{version}: telemetry of {id}"
        );
        assert_eq!(x.x.to_bits(), y.x.to_bits(), "{version}: x of {id}");
        assert_eq!(x.y.to_bits(), y.y.to_bits(), "{version}: y of {id}");
    }
    assert_eq!(a.by_id, b.by_id, "{version}: by_id");
    assert_eq!(a.by_trigger, b.by_trigger, "{version}: by_trigger");
    assert_eq!(
        a.inventory_by_item, b.inventory_by_item,
        "{version}: inventory_by_item"
    );
    assert_eq!(
        a.inventory_slots, b.inventory_slots,
        "{version}: inventory_slots"
    );
    assert_eq!(a.by_recipe, b.by_recipe, "{version}: by_recipe");
    assert_eq!(a.key_hashes, b.key_hashes, "{version}: key_hashes");
}

/// The text of every entry is the committed one too (key order inside the
/// conditions included). Goes with the committed document.
#[test]
fn jar_advancement_texts_equal_the_committed_texts() {
    for version in plank_data::game_version::ALL {
        let committed: Value =
            serde_json::from_str(crate::embedded::advancements_json(version)).unwrap();
        for (id, text) in jar_entries(version) {
            assert_eq!(
                text,
                serde_json::to_string(&committed[&id]).unwrap(),
                "{version}: {id}"
            );
        }
    }
}

/// The unlock table derived from the manager built on the jar equals the one the
/// committed unlock document gives, and the `recipes/` tree has exactly one
/// advancement more than there are unlocked recipes: the empty root. Goes with the
/// committed documents.
#[test]
fn jar_unlock_table_equals_the_committed_unlocks() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for version in plank_data::game_version::ALL {
        let unlocks: Value =
            serde_json::from_str(crate::embedded::recipe_unlocks_json(version)).unwrap();
        let unlocked = unlocks.as_object().unwrap().len();
        assert_eq!(
            unlocked,
            match version {
                GameVersion::V26_3 => 1739,
                GameVersion::V26_4 => 1791,
            },
            "{version}: unlocked recipes"
        );
        let loaded = jar_entries(version);
        let tree: Vec<&str> = loaded
            .iter()
            .map(|(id, _)| id.as_str())
            .filter(|id| id.starts_with("minecraft:recipes/"))
            .collect();
        // The one file more: the empty root, which rewards and unlocks nothing.
        assert_eq!(tree.len(), unlocked + 1, "{version}: recipes/ files");
        assert!(tree.contains(&"minecraft:recipes/root"), "{version}");

        plank_data::game_data::with_version(version, || {
            let recipes = crate::recipe::manager_of(version);
            let block = plank_data::packed::pack_entries(loaded.clone()).unwrap();
            let manager = AdvancementManager::from_block(&block).unwrap();
            let derived =
                crate::recipe::unlock::UnlockTable::from_advancements(recipes, &manager).unwrap();
            let committed = crate::recipe::unlock::UnlockTable::from_json(
                recipes,
                crate::embedded::recipe_unlocks_json(version),
            )
            .unwrap();
            assert!(derived == committed, "{version}: unlock tables differ");
        });
    }
}

/// Both releases build their managers from the jar: counts, order by plain id and a
/// few spot values. The figures are the jar's own.
#[test]
fn jar_advancements_build_both_managers_in_id_order() {
    for version in plank_data::game_version::ALL {
        let manager = AdvancementManager::try_of(version).unwrap();
        let (total, recipe_tree) = match version {
            GameVersion::V26_3 => (1866, 1740),
            GameVersion::V26_4 => (1919, 1792),
        };
        assert_eq!(manager.len(), total, "{version}");
        let ids: Vec<&str> = manager.entries().map(|(_, a)| a.id.as_str()).collect();
        assert!(ids.windows(2).all(|w| w[0] < w[1]), "{version}: order");
        let tree = ids
            .iter()
            .filter(|id| id.starts_with("minecraft:recipes/"))
            .count();
        assert_eq!(tree, recipe_tree, "{version}: recipes/ tree");
        // The six tree roots, the first of them first in plain order.
        let roots: Vec<&str> = manager
            .entries()
            .filter(|(_, a)| a.is_root())
            .map(|(_, a)| a.id.as_str())
            .collect();
        assert_eq!(
            roots,
            [
                "minecraft:adventure/root",
                "minecraft:end/root",
                "minecraft:husbandry/root",
                "minecraft:nether/root",
                "minecraft:recipes/root",
                "minecraft:story/root",
            ],
            "{version}"
        );
        let stone = manager.by_id("minecraft:story/mine_stone").unwrap();
        let root = manager.by_id("minecraft:story/root").unwrap();
        let advancement = manager.get(stone).unwrap();
        assert_eq!(advancement.parent, Some(root), "{version}");
        assert_eq!(advancement.root, root, "{version}");
        assert_eq!(advancement.criteria.len(), 1, "{version}");
        assert_eq!(
            advancement.criteria[0].trigger, "minecraft:inventory_changed",
            "{version}"
        );
        // Recipe entries keep their criteria in file order: the recipe criterion,
        // then the unlock that fires on the first tick.
        let table = manager
            .by_id("minecraft:recipes/decorations/crafting_table")
            .unwrap();
        let names: Vec<&str> = manager
            .get(table)
            .unwrap()
            .criteria
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(names, ["has_the_recipe", "unlock_right_away"], "{version}");
        // 26.4 only.
        assert_eq!(
            manager
                .by_id("minecraft:adventure/what_goes_around_comes_around")
                .is_some(),
            version == GameVersion::V26_4,
            "{version}"
        );
        assert_eq!(
            manager
                .by_id("minecraft:recipes/building_blocks/calcite_pillar")
                .is_some(),
            version == GameVersion::V26_4,
            "{version}"
        );
    }
}

/// The start-up validation proves every installed advancement decodes without
/// building (or keeping) a manager: after it no manager stands yet, the block still
/// waits in its slot, and the first use builds the manager from that block and frees it.
#[test]
fn start_validation_decodes_without_building_a_manager() {
    plank_mojang::testing::install_advancements().expect("official server jar");
    for version in plank_data::game_version::ALL {
        AdvancementManager::validate_installed(version).unwrap();
        assert!(
            installed::manager_slot(version).get().is_none(),
            "{version}: validation must not build the manager"
        );
        assert!(
            plank_data::advancements::advancements_installed(version),
            "{version}: validation leaves the block for the first use"
        );
        let manager = AdvancementManager::try_of(version).unwrap();
        assert!(manager.by_id("minecraft:story/root").is_some(), "{version}");
        assert!(
            installed::manager_slot(version).get().is_some(),
            "{version}: first use builds the manager"
        );
        assert!(
            !plank_data::advancements::advancements_installed(version),
            "{version}: the block is freed once the manager stands"
        );
    }
}

/// An advancement that does not decode fails the validation, naming it.
#[test]
fn start_validation_names_the_advancement_that_does_not_decode() {
    let no_trigger = r#"{"criteria":{"c":{}}}"#.to_owned();
    let error = validate_entries(
        GameVersion::V26_3,
        &[
            ("minecraft:a/fine", MINIMAL.to_owned()),
            ("minecraft:a/no_trigger", no_trigger),
        ],
    )
    .unwrap_err();
    assert!(error.contains("minecraft:a/no_trigger"), "{error}");
    let error = validate_entries(
        GameVersion::V26_3,
        &[("minecraft:a/broken", "{not json".to_owned())],
    )
    .unwrap_err();
    assert!(error.contains("minecraft:a/broken"), "{error}");
    let error = validate_entries(
        GameVersion::V26_3,
        &[("minecraft:a/not_an_object", "[]".to_owned())],
    )
    .unwrap_err();
    assert!(error.contains("minecraft:a/not_an_object"), "{error}");
}

/// A parent that is not an advancement of the set fails the validation, naming the
/// advancement and its parent.
#[test]
fn start_validation_names_the_advancement_whose_parent_is_unknown() {
    let error = validate_entries(
        GameVersion::V26_4,
        &[
            ("minecraft:a/root", MINIMAL.to_owned()),
            ("minecraft:a/orphan", child_of("minecraft:a/missing")),
        ],
    )
    .unwrap_err();
    assert!(error.contains("minecraft:a/orphan"), "{error}");
    assert!(error.contains("minecraft:a/missing"), "{error}");
}

/// A parent chain that loops fails the validation, naming an advancement on it, and a
/// valid tree (parents may follow their children in the order) passes.
#[test]
fn start_validation_rejects_a_parent_cycle() {
    let error = validate_entries(
        GameVersion::V26_3,
        &[
            ("minecraft:a/one", child_of("minecraft:a/two")),
            ("minecraft:a/two", child_of("minecraft:a/three")),
            ("minecraft:a/three", child_of("minecraft:a/one")),
            ("minecraft:a/zero", MINIMAL.to_owned()),
        ],
    )
    .unwrap_err();
    assert!(error.contains("parent cycle"), "{error}");
    assert!(error.contains("minecraft:a/"), "{error}");
    let error = validate_entries(
        GameVersion::V26_3,
        &[("minecraft:a/self", child_of("minecraft:a/self"))],
    )
    .unwrap_err();
    assert!(error.contains("minecraft:a/self"), "{error}");
    validate_entries(
        GameVersion::V26_3,
        &[
            ("minecraft:a/child", child_of("minecraft:b/root")),
            ("minecraft:b/root", MINIMAL.to_owned()),
        ],
    )
    .unwrap();
}

/// The parent check works over ids and parents alone: a repeated id and a parent
/// outside the set are named.
#[test]
fn the_link_check_names_a_repeated_id_and_an_unknown_parent() {
    let link = |id: &str, parent: Option<&str>| (id.to_owned(), parent.map(str::to_owned));
    let error = installed::check_links(&[link("minecraft:a", None), link("minecraft:a", None)])
        .unwrap_err();
    assert!(error.contains("minecraft:a"), "{error}");
    let error = installed::check_links(&[link("minecraft:a", Some("minecraft:b"))]).unwrap_err();
    assert!(error.contains("unknown parent minecraft:b"), "{error}");
    installed::check_links(&[
        link("minecraft:a", Some("minecraft:b")),
        link("minecraft:b", None),
    ])
    .unwrap();
}

/// Concurrent first use builds each manager once: every thread released together at
/// the barrier gets the very same manager for both releases, and none loses the
/// hand-over race to a "read before it was installed" error. Under nextest the
/// managers are really unbuilt when the threads start; nothing here builds one
/// before the barrier.
#[test]
fn concurrent_first_use_builds_one_manager_per_version() {
    plank_mojang::testing::install_advancements().expect("official server jar");
    let barrier = std::sync::Barrier::new(8);
    let results: Vec<[&'static AdvancementManager; 2]> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    [
                        AdvancementManager::try_of(GameVersion::V26_3).expect("26.3 manager"),
                        AdvancementManager::try_of(GameVersion::V26_4).expect("26.4 manager"),
                    ]
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("a building thread panicked"))
            .collect()
    });
    for version in 0..2 {
        for result in &results[1..] {
            assert!(
                std::ptr::eq(results[0][version], result[version]),
                "version index {version}: threads got different managers"
            );
        }
    }
    assert!(!std::ptr::eq(results[0][0], results[0][1]));
}
