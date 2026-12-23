//! The advancements read from the official server jar: the manager they build,
//! the start-up validation, the first-use build and its concurrency, and the
//! unlock table derived from them. The figures asserted are the jar's own; the
//! committed documents these once equalled left the repository with the switch to
//! reading the jar.
//!
//! Under nextest every test runs in its own process, so the hand-over slots and
//! manager caches these tests look at start empty or freshly installed.

use super::*;
use plank_data::GameVersion;
use sha2::{Digest, Sha256};

/// The plain advancements of `version` as the loader reads them from its jar.
fn jar_entries(version: GameVersion) -> Vec<(String, String)> {
    let release = plank_mojang::game_version(version.release_name()).expect("a listed release");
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

/// Every advancement's id and text, in manager order, through one digest per release. The
/// expected digests were computed from the advancement documents that were committed
/// before the advancements were read from the server jar, not from what the loader gives.
#[test]
fn advancements_keep_the_ids_content_and_order_of_the_former_tables() {
    for (version, count, expected) in [
        (
            GameVersion::V26_3,
            1866,
            "5bd0f9ff65fc2d6fe6cbf15677f43c28d754211f69f07c47b53b0a46a53921eb",
        ),
        (
            GameVersion::V26_4,
            1919,
            "82aea32b26926fc1b3dea096b194ad8a34b572d0051ae37ee58f419db3064f08",
        ),
    ] {
        let texts: std::collections::HashMap<String, String> =
            jar_entries(version).into_iter().collect();
        let manager = AdvancementManager::try_of(version).unwrap();
        assert_eq!(manager.len(), count, "{version}");
        assert_eq!(texts.len(), count, "{version}");
        let mut hash = Sha256::new();
        for (_, advancement) in manager.entries() {
            hash.update(format!("{}\n{}\n", advancement.id, texts[&advancement.id]));
        }
        assert_eq!(format!("{:x}", hash.finalize()), expected, "{version}");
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

/// The start-up validation waits for a first build that is running for another server
/// of the same process. In the middle of that build the block is already taken and no
/// manager stands yet; a validation that looked then would find neither. Here the build
/// is held at exactly that point, and the validation must come out with the manager the
/// build published, without asking for the advancements again. (Own process under
/// nextest.)
#[test]
fn start_validation_waits_for_a_running_first_decode() {
    plank_mojang::testing::install_advancements().expect("official server jar");
    let version = GameVersion::V26_3;
    let building = installed::build_lock(version).lock().unwrap();
    let block = plank_data::advancements::take_advancements(version).expect("installed");
    std::thread::scope(|scope| {
        let (entering, entered) = std::sync::mpsc::channel();
        let validation = scope.spawn(move || {
            entering.send(()).unwrap();
            AdvancementManager::validate_installed(version)
        });
        entered.recv().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let built =
            plank_data::game_data::with_version(version, || AdvancementManager::from_block(&block))
                .unwrap();
        assert!(installed::manager_slot(version).set(built).is_ok());
        drop(building);
        validation.join().unwrap().unwrap();
    });
    assert!(
        !plank_data::advancements::advancements_installed(version),
        "the validation looked for the advancements while they were being decoded"
    );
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

/// The unlock table is derived from the manager and the recipes of each release:
/// the crafting table unlocks on the first tick, the eleven boats and rafts on
/// entering water, and the chest once ten slots are in use.
#[test]
fn the_unlock_table_derives_from_the_jar_advancements() {
    for version in plank_data::game_version::ALL {
        plank_data::game_data::with_version(version, || {
            let table = crate::recipe::unlock::unlocks_of(version);
            let recipes = crate::recipe::manager_of(version);
            let recipe = |name: &str| recipes.by_id(name).unwrap();
            assert_eq!(
                table.on_tick(),
                [recipe("minecraft:crafting_table")],
                "{version}"
            );
            assert!(table.has_enter_block(), "{version}");
            let water = table.on_enter_block("minecraft:water");
            assert_eq!(water.len(), 11, "{version}");
            assert!(water.contains(&recipe("minecraft:oak_boat")), "{version}");
            assert!(
                table.on_enter_block("minecraft:lava").is_empty(),
                "{version}"
            );
            let empty = plank_items::ItemStack::EMPTY;
            assert_eq!(
                table.on_inventory_changed(&empty, 10),
                [recipe("minecraft:chest")],
                "{version}"
            );
            assert!(
                table.on_inventory_changed(&empty, 9).is_empty(),
                "{version}"
            );
            // Recipes with an item or tag unlock come out in registry order.
            let log = plank_items::ItemId::from_name("minecraft:oak_log").unwrap();
            let from_log = table.on_inventory_changed(&plank_items::ItemStack::of(log, 1), 1);
            assert!(
                from_log.contains(&recipe("minecraft:oak_planks")),
                "{version}"
            );
            assert!(from_log.windows(2).all(|w| w[0] < w[1]), "{version}");
        });
    }
}

/// A field of the wrong shape fails the validation, naming the advancement.
#[test]
fn start_validation_names_the_advancement_with_a_misshapen_field() {
    for field in [
        r#""parent":3"#,
        r#""rewards":[]"#,
        r#""requirements":{}"#,
        r#""requirements":[1]"#,
    ] {
        let text =
            format!(r#"{{{field},"criteria":{{"c":{{"trigger":"minecraft:impossible"}}}}}}"#);
        let error =
            validate_entries(GameVersion::V26_3, &[("minecraft:a/misshapen", text)]).unwrap_err();
        assert!(error.contains("minecraft:a/misshapen"), "{field}: {error}");
    }
}
