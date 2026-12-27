//! The loot read from the official server jar: what it holds, the start-up
//! validation, the first-use build and its concurrency. The counts and digests were
//! taken from the committed documents and hand-written tables before they left the
//! repository, and the jar's loot matched them.
//!
//! Under nextest every test runs in its own process, so the hand-over slots and map
//! caches these tests look at start empty or freshly installed.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use plank_data::GameVersion;
use plank_data::loot::{BLOCK_TABLES, OTHER_TABLES, PackedTables, TRIAL_SPAWNERS};
use plank_data::packed::{pack_entries, unpack_entries};
use plank_nbt::{Tag, to_network_bytes};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::installed;
use crate::block_entity::trial_spawner::registry;

fn digest<'a>(entries: impl Iterator<Item = (&'a String, Vec<u8>)>) -> (usize, String) {
    let mut hash = Sha256::new();
    let mut count = 0;
    for (id, bytes) in entries {
        hash.update(id.as_bytes());
        hash.update([0]);
        hash.update(&bytes);
        hash.update([0]);
        count += 1;
    }
    let mut hex = String::new();
    for byte in hash.finalize() {
        write!(hex, "{byte:02x}").unwrap();
    }
    (count, hex)
}

/// The value with every object's keys sorted: the canonical text of the digests.
fn sorted_keys(value: &Value) -> Value {
    match value {
        Value::Object(object) => {
            let ordered: BTreeMap<&String, &Value> = object.iter().collect();
            Value::Object(
                ordered
                    .into_iter()
                    .map(|(key, value)| (key.clone(), sorted_keys(value)))
                    .collect(),
            )
        }
        Value::Array(list) => Value::Array(list.iter().map(sorted_keys).collect()),
        other => other.clone(),
    }
}

fn values(block: &[u8]) -> BTreeMap<String, Value> {
    unpack_entries(block)
        .map(|entry| {
            let (id, text) = entry.unwrap();
            (id, serde_json::from_str(&text).unwrap())
        })
        .collect()
}

fn json_digest(tables: &BTreeMap<String, Value>) -> (usize, String) {
    digest(
        tables
            .iter()
            .map(|(id, value)| (id, sorted_keys(value).to_string().into_bytes())),
    )
}

const PINS_26_3: [(usize, &str); 4] = [
    (
        1201,
        "f0b2dee72aaa1354b1474f1eb2780546ec153957758bd8951116ce0ee6c99341",
    ),
    (
        2,
        "0175606f5cc2f7acc9e8abe6bbc68a7e37fbd34dc0916cf4622e1ca30db109db",
    ),
    (
        213,
        "d6b05b01d45ba3b1239646bca4d11c5b8293463c8c7c519da4a0192a017e5af6",
    ),
    (
        28,
        "006d627684eab3a92a2e6e390db9d5d7d79f6aad61ca38d06e48399401a15577",
    ),
];
const PINS_26_4: [(usize, &str); 4] = [
    (
        1226,
        "c145214bf02cf5556e45ea813f6014ae9d51e681676e679a12ceb698bca67fb0",
    ),
    (
        2,
        "0175606f5cc2f7acc9e8abe6bbc68a7e37fbd34dc0916cf4622e1ca30db109db",
    ),
    (
        214,
        "5060c96ebedc11a42c70db0ed86c7fc7e68011d9f536baa9a5dba305d879f7b4",
    ),
    (
        28,
        "006d627684eab3a92a2e6e390db9d5d7d79f6aad61ca38d06e48399401a15577",
    ),
];

/// Per version: block tables, their predicates, the other tables and the trial
/// spawner configs, each as `(count, SHA-256)` over ids and canonical texts in id
/// order. The configs' text is the network NBT of their inline form. For
/// `gameplay/chicken_lay` and `brush/armadillo` the digest of the other tables
/// covers the jar's text: the first now picks the egg by variant, the second only
/// has another table type than the table written by hand.
fn pins(version: GameVersion) -> [(usize, &'static str); 4] {
    match version {
        GameVersion::V26_3 => PINS_26_3,
        GameVersion::V26_4 => PINS_26_4,
    }
}

#[test]
fn jar_loot_matches_the_pinned_digests() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut interaction_digests = Vec::new();
    for version in plank_data::game_version::ALL {
        let blocks = BLOCK_TABLES.take(version).expect("installed");
        let others = OTHER_TABLES.take(version).expect("installed");
        let block = TRIAL_SPAWNERS.take(version).expect("installed");
        let configs: BTreeMap<String, Vec<u8>> = registry::build(&block)
            .unwrap()
            .into_iter()
            .map(|(id, config)| {
                let bytes = to_network_bytes(&Tag::Compound(config.encode())).unwrap();
                (id, bytes)
            })
            .collect();
        assert!(values(&others.predicates).is_empty(), "{version}");
        // The interaction tables had no committed copy to compare with when they were first
        // read, so they have a digest of their own and the group pins stay as they were.
        let mut tables = values(&others.tables);
        let interaction: BTreeMap<String, Value> = INTERACTION_TABLES
            .iter()
            .filter_map(|path| tables.remove_entry(&format!("minecraft:{path}")))
            .collect();
        interaction_digests.push(json_digest(&interaction));
        let got = [
            json_digest(&values(&blocks.tables)),
            json_digest(&values(&blocks.predicates)),
            json_digest(&tables),
            digest(configs.iter().map(|(id, bytes)| (id, bytes.clone()))),
        ];
        let got: Vec<(usize, &str)> = got.iter().map(|(n, hex)| (*n, hex.as_str())).collect();
        assert_eq!(got, pins(version), "{version}");
    }
    let interaction_digests: Vec<(usize, &str)> = interaction_digests
        .iter()
        .map(|(count, hex)| (*count, hex.as_str()))
        .collect();
    assert_eq!(interaction_digests, INTERACTION_PINS);
}

/// The digest of [`INTERACTION_TABLES`], per version in [`plank_data::game_version::ALL`]'s
/// order.
const INTERACTION_PINS: [(usize, &str); 2] = [
    (
        33,
        "f2b170bbce2990e4d30af6764434826da95a4a13321de409a4ed32bdc2ddbe13",
    ),
    (
        33,
        "f2b170bbce2990e4d30af6764434826da95a4a13321de409a4ed32bdc2ddbe13",
    ),
];

/// Both releases build their maps from the packed blocks: the ids are unique, every
/// table decodes, and a few values are where they belong.
#[test]
fn jar_loot_builds_both_releases() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for version in plank_data::game_version::ALL {
        plank_data::game_data::with_version(version, || {
            let blocks = installed::block_tables(version);
            let others = installed::entity_tables(version);
            assert!(blocks.errors().is_empty(), "{:?}", blocks.errors());
            assert!(others.errors().is_empty(), "{:?}", others.errors());
            let (block_count, listed) = match version {
                GameVersion::V26_3 => (1201, 238),
                GameVersion::V26_4 => (1226, 239),
            };
            assert_eq!(blocks.len(), block_count, "{version}");
            assert_eq!(others.len(), listed, "{version}");
            assert_eq!(others.trial_chamber_ids().len(), 11, "{version}");
            for id in [
                "minecraft:entities/zombie",
                "minecraft:entities/sheep/white",
                "minecraft:chests/simple_dungeon",
                "minecraft:archaeology/desert_pyramid",
                "minecraft:gameplay/turtle_grow",
                "minecraft:gameplay/fishing/treasure",
                "minecraft:gameplay/hero_of_the_village/baby_gift",
            ] {
                assert!(others.get(id).is_some(), "{version} {id}");
            }
            assert!(
                others
                    .reward("minecraft:spawners/trial_chamber/key")
                    .is_some()
            );
            assert!(
                others
                    .trial_chamber("minecraft:equipment/trial_chamber_melee")
                    .is_some()
            );
            let ids = super::table_ids();
            for id in [
                "minecraft:blocks/stone",
                "minecraft:chests/trial_chambers/reward",
                "minecraft:equipment/trial_chamber",
            ] {
                assert!(ids.iter().any(|i| i == id), "{version} {id}");
            }
            // The trial spawner reward tables are registered tables: `/loot` takes them.
            assert!(
                ids.iter()
                    .any(|i| i == "minecraft:spawners/trial_chamber/key")
            );
            let configs = registry::configs(version);
            assert_eq!(configs.len(), 28, "{version}");
        });
    }
}

/// The blocks the game itself gives no loot (`Properties.noLootTable`), the same in both
/// releases.
const WITHOUT_LOOT: [&str; 22] = [
    "minecraft:air",
    "minecraft:barrier",
    "minecraft:bedrock",
    "minecraft:bubble_column",
    "minecraft:cave_air",
    "minecraft:chain_command_block",
    "minecraft:command_block",
    "minecraft:end_gateway",
    "minecraft:end_portal",
    "minecraft:end_portal_frame",
    "minecraft:jigsaw",
    "minecraft:lava",
    "minecraft:light",
    "minecraft:moving_piston",
    "minecraft:piston_head",
    "minecraft:repeating_command_block",
    "minecraft:structure_block",
    "minecraft:structure_void",
    "minecraft:test_block",
    "minecraft:test_instance_block",
    "minecraft:void_air",
    "minecraft:water",
];

/// Every block of both releases has a loot table, its own or the one of its standing block,
/// except those the game gives none. A block that loses its table is named here.
#[test]
fn every_block_has_loot_or_is_listed_without() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for version in plank_data::game_version::ALL {
        plank_data::game_data::with_version(version, || {
            let mut without: Vec<&str> = plank_data::blocks::BLOCKS
                .iter()
                .filter(|block| plank_data::blocks::block_in_version(block.name).is_some())
                .filter(|block| super::block_table(block.default_state).is_none())
                .map(|block| block.name)
                .collect();
            without.sort_unstable();
            assert_eq!(without, WITHOUT_LOOT, "{version}");
        });
    }
}

/// Every wall block drops the item that places it, like its standing block, and nothing else.
/// The item comes from the block data, not from the name rule under test. Silk Touch, because
/// coral fans drop only with it.
#[test]
fn every_wall_block_drops_the_item_that_places_it() {
    use super::drops::{Breaker, DropRandom, block_drops};
    use super::eval::Neighbours;
    use plank_data::blocks::{BLOCKS, block_in_version, block_index};

    let silk = super::tests::tool("minecraft:diamond_pickaxe", &[("minecraft:silk_touch", 1)]);
    for version in plank_data::game_version::ALL {
        plank_data::game_data::with_version(version, || {
            let tables = super::block_tables();
            let mut wall_blocks = 0;
            let mut wrong = Vec::new();
            for block in BLOCKS {
                let index = block_index(block.default_state).unwrap();
                let own = u32::try_from(index).unwrap();
                if block_in_version(block.name).is_none()
                    || tables.source(own).is_none_or(|source| source == own)
                {
                    continue;
                }
                wall_blocks += 1;
                let mut world = crate::world::memory::MemoryWorld::new();
                let origin = plank_types::BlockPos::new(0, 64, 0);
                let around = Neighbours::at(&world, origin);
                let drops: Vec<(&str, i32)> = block_drops(
                    &mut world,
                    &mut DropRandom::new(1),
                    origin,
                    block.default_state,
                    None,
                    around,
                    Breaker {
                        entity: Some(1),
                        tool: &silk,
                    },
                )
                .iter()
                .map(|stack| (stack.item().name(), stack.count()))
                .collect();
                let item = plank_data::items::clone_item(index)
                    .and_then(plank_data::items::item_name)
                    .unwrap();
                if drops != [(item, 1)] {
                    wrong.push((block.name, drops));
                }
            }
            // 4 torches, 13 signs, 13 hanging signs, 7 heads, 16 banners and 10 coral fans.
            assert_eq!(wall_blocks, 63, "{version}");
            assert!(wrong.is_empty(), "{version}: {wrong:?}");
            // The data has no table under a wall block's name, so none is offered by name.
            assert!(super::table_by_id("minecraft:blocks/wall_torch").is_none());
            assert!(super::table_by_id("minecraft:blocks/torch").is_some());
        });
    }
}

/// Replaces the content of a slot with invented entries.
fn replace_tables(
    slot: &plank_data::loot::Slot<PackedTables>,
    version: GameVersion,
    entries: &[(&str, &str)],
) {
    let pack = |entries: &[(&str, &str)]| {
        pack_entries(
            entries
                .iter()
                .map(|(id, text)| ((*id).to_owned(), (*text).to_owned())),
        )
        .unwrap()
    };
    drop(slot.take(version));
    assert!(slot.install(
        version,
        PackedTables {
            tables: pack(entries),
            predicates: pack(&[]),
        }
    ));
}

#[test]
fn start_validation_names_what_does_not_decode() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let version = GameVersion::V26_3;
    installed::validate_installed(version).unwrap();
    let good = BLOCK_TABLES.take(version).expect("installed");

    let bad = r#"{"type":"minecraft:block","pools":[{"rolls":1}]}"#;
    replace_tables(&BLOCK_TABLES, version, &[("minecraft:blocks/stone", bad)]);
    let error = installed::validate_installed(version).unwrap_err();
    assert!(error.contains("minecraft:blocks/stone"), "{error}");
    drop(BLOCK_TABLES.take(version));
    BLOCK_TABLES.install(version, good);

    let bad = r#"{"type":"minecraft:gift","pools":[{"rolls":1}]}"#;
    let good = OTHER_TABLES.take(version).expect("installed");
    replace_tables(
        &OTHER_TABLES,
        version,
        &[("minecraft:gameplay/invented", bad)],
    );
    let error = installed::validate_installed(version).unwrap_err();
    assert!(error.contains("minecraft:gameplay/invented"), "{error}");
    drop(OTHER_TABLES.take(version));
    OTHER_TABLES.install(version, good);

    drop(TRIAL_SPAWNERS.take(version));
    let block = pack_entries([(
        "minecraft:invented".to_owned(),
        r#"{"spawn_range":0}"#.to_owned(),
    )])
    .unwrap();
    TRIAL_SPAWNERS.install(version, block);
    let error = installed::validate_installed(version).unwrap_err();
    assert!(error.contains("minecraft:invented"), "{error}");
}

#[test]
fn nothing_is_decoded_after_the_start_validation_and_first_use_builds() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let version = GameVersion::V26_3;
    installed::validate_installed(version).unwrap();
    assert!(installed::block_slot(version).get().is_none());
    assert!(installed::entity_slot(version).get().is_none());
    assert!(!registry::is_built(version));
    assert!(BLOCK_TABLES.is_installed(version));
    assert!(OTHER_TABLES.is_installed(version));
    assert!(TRIAL_SPAWNERS.is_installed(version));

    plank_data::game_data::with_version(version, || {
        installed::block_tables(version);
        installed::entity_tables(version);
        registry::configs(version);
    });
    assert!(installed::block_slot(version).get().is_some());
    assert!(installed::entity_slot(version).get().is_some());
    assert!(registry::is_built(version));
    assert!(!BLOCK_TABLES.is_installed(version));
    assert!(!OTHER_TABLES.is_installed(version));
    assert!(!TRIAL_SPAWNERS.is_installed(version));
    installed::validate_installed(version).unwrap();
}

#[test]
fn concurrent_first_use_gives_every_thread_the_maps() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let barrier = std::sync::Barrier::new(8);
    let results: Vec<Vec<(usize, usize, usize)>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    plank_data::game_version::ALL
                        .iter()
                        .map(|&version| {
                            plank_data::game_data::with_version(version, || {
                                (
                                    std::ptr::from_ref(installed::block_tables(version)).addr(),
                                    std::ptr::from_ref(installed::entity_tables(version)).addr(),
                                    std::ptr::from_ref(registry::configs(version)).addr(),
                                )
                            })
                        })
                        .collect()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("a building thread panicked"))
            .collect()
    });
    assert!(results.windows(2).all(|w| w[0] == w[1]));
    assert_ne!(results[0][0], results[0][1]);
}

/// The validation of a second server of this process that arrives while a first use
/// is building (the blocks taken, the maps not yet published) waits for it.
#[test]
fn start_validation_waits_for_a_running_first_build() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let version = GameVersion::V26_3;
    let building = installed::build_lock(version);
    let blocks = BLOCK_TABLES.take(version).expect("installed");
    let others = OTHER_TABLES.take(version).expect("installed");
    let configs = TRIAL_SPAWNERS.take(version).expect("installed");
    std::thread::scope(|scope| {
        let (entering, entered) = std::sync::mpsc::channel();
        let validation = scope.spawn(move || {
            entering.send(()).unwrap();
            installed::validate_installed(version)
        });
        entered.recv().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        plank_data::game_data::with_version(version, || {
            let built = installed::build_block_tables(&blocks);
            assert!(installed::block_slot(version).set(built).is_ok());
            let built = installed::build_entity_tables(&others);
            assert!(installed::entity_slot(version).set(built).is_ok());
            assert!(
                registry::slot(version)
                    .set(registry::build(&configs).unwrap())
                    .is_ok()
            );
        });
        drop(building);
        validation.join().unwrap().unwrap();
    });
}

/// Every entity table of the jar is an entity table drawing from the sequence of its
/// own id.
#[test]
fn entity_loot_tables_are_well_formed() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for version in plank_data::game_version::ALL {
        let tables = values(&OTHER_TABLES.take(version).expect("installed").tables);
        let entities: Vec<_> = tables
            .iter()
            .filter(|(id, _)| id.starts_with("minecraft:entities/"))
            .collect();
        for (id, table) in &entities {
            assert_eq!(table["type"], "minecraft:entity", "{version}: {id}");
            assert_eq!(table["random_sequence"], id.as_str(), "{version}: {id}");
        }
        for id in [
            "minecraft:entities/zombie",
            "minecraft:entities/skeleton",
            "minecraft:entities/creeper",
            "minecraft:entities/cow",
            "minecraft:entities/sheep/white",
        ] {
            assert!(tables.contains_key(id), "{version}: {id}");
        }
    }
}

#[test]
fn a_failed_config_build_is_kept_and_names_the_config() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let version = GameVersion::V26_3;
    drop(TRIAL_SPAWNERS.take(version));
    let block = pack_entries([(
        "minecraft:invented".to_owned(),
        r#"{"spawn_range":0}"#.to_owned(),
    )])
    .unwrap();
    TRIAL_SPAWNERS.install(version, block);
    let first = registry::try_configs(version).unwrap_err();
    assert!(first.contains("minecraft:invented"), "{first}");
    assert_eq!(registry::try_configs(version).unwrap_err(), first);
    assert_eq!(installed::validate_installed(version).unwrap_err(), first);
}

/// The tables of `carve`, `charged_creeper`, `harvest`, `shearing` and `till`.
const INTERACTION_TABLES: [&str; 33] = [
    "carve/pumpkin",
    "charged_creeper/creeper",
    "charged_creeper/piglin",
    "charged_creeper/root",
    "charged_creeper/skeleton",
    "charged_creeper/wither_skeleton",
    "charged_creeper/zombie",
    "harvest/beehive",
    "harvest/cave_vine",
    "harvest/sweet_berry_bush",
    "shearing/bogged",
    "shearing/mooshroom",
    "shearing/mooshroom/brown",
    "shearing/mooshroom/red",
    "shearing/sheep",
    "shearing/sheep/black",
    "shearing/sheep/blue",
    "shearing/sheep/brown",
    "shearing/sheep/cyan",
    "shearing/sheep/gray",
    "shearing/sheep/green",
    "shearing/sheep/light_blue",
    "shearing/sheep/light_gray",
    "shearing/sheep/lime",
    "shearing/sheep/magenta",
    "shearing/sheep/orange",
    "shearing/sheep/pink",
    "shearing/sheep/purple",
    "shearing/sheep/red",
    "shearing/sheep/white",
    "shearing/sheep/yellow",
    "shearing/snow_golem",
    "till/rooted_dirt",
];

#[test]
fn both_releases_offer_the_interaction_tables() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for version in plank_data::game_version::ALL {
        plank_data::game_data::with_version(version, || {
            let ids = super::table_ids();
            for path in INTERACTION_TABLES {
                let id = format!("minecraft:{path}");
                assert!(super::table_by_id(&id).is_some(), "{version} {id}");
                assert!(ids.contains(&id), "{version} {id} not suggested");
            }
        });
    }
}
