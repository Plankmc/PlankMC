//! The loot read from the official server jar equals the committed documents and the
//! hand-written tables, table by table. Goes away with them.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::Write as _;

use plank_data::GameVersion;
use plank_data::loot::{BLOCK_TABLES, OTHER_TABLES, PackedTables, TRIAL_SPAWNERS};
use plank_data::packed::unpack_entries;
use plank_nbt::{Tag, to_network_bytes};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::table::{LootTable, decode_entity_table};
use super::{entity, fishing, installed, trial_chamber};
use crate::block_entity::trial_spawner::{self, registry};

/// The two tables whose jar text differs from the committed one.
const CHICKEN_LAY: &str = "minecraft:gameplay/chicken_lay";
const BRUSH_ARMADILLO: &str = "minecraft:brush/armadillo";

/// A decoded table as text: its item modifiers compare by identity, so tables
/// decoded apart are compared by their structure.
fn shape(table: Option<&LootTable>) -> String {
    format!("{table:?}")
}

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

fn json_digest(tables: &BTreeMap<String, Value>) -> (usize, String) {
    digest(
        tables
            .iter()
            .map(|(id, value)| (id, sorted_keys(value).to_string().into_bytes())),
    )
}

fn jar_values(block: &[u8]) -> BTreeMap<String, Value> {
    unpack_entries(block)
        .map(|entry| {
            let (id, text) = entry.unwrap();
            (id, serde_json::from_str(&text).unwrap())
        })
        .collect()
}

fn add_document(json: &str, tables: &mut BTreeMap<String, Value>) -> Map<String, Value> {
    let document: Value = serde_json::from_str(json).unwrap();
    for (id, table) in document["tables"].as_object().unwrap() {
        if let Some(old) = tables.insert(id.clone(), table.clone()) {
            assert_eq!(&old, table, "{id}: two committed copies differ");
        }
    }
    document["predicates"].as_object().unwrap().clone()
}

fn hand_written<'a>(
    sources: impl Iterator<Item = &'a (&'a str, &'a str)>,
    tables: &mut BTreeMap<String, Value>,
) {
    for (id, text) in sources {
        let value = serde_json::from_str(text).unwrap();
        assert!(tables.insert((*id).to_owned(), value).is_none(), "{id}");
    }
}

fn block_name(block: u32) -> String {
    let name = plank_data::registry::static_registry("minecraft:block")
        .and_then(|registry| registry.entry(block))
        .unwrap();
    format!(
        "minecraft:blocks/{}",
        name.strip_prefix("minecraft:").unwrap()
    )
}

fn take(slot: &plank_data::loot::Slot<PackedTables>, version: GameVersion) -> PackedTables {
    slot.take(version).expect("installed")
}

fn check_blocks(version: GameVersion) {
    let packed = take(&BLOCK_TABLES, version);
    let jar = jar_values(&packed.tables);
    let mut committed = BTreeMap::new();
    let json = crate::embedded::loot_blocks_json(version);
    let predicates = add_document(json, &mut committed);
    assert_eq!(
        jar.keys().collect::<Vec<_>>(),
        committed.keys().collect::<Vec<_>>()
    );
    for (id, value) in &committed {
        assert_eq!(&jar[id], value, "{version} {id}");
    }
    let jar_predicates: Map<String, Value> = jar_values(&packed.predicates).into_iter().collect();
    assert_eq!(jar_predicates, predicates, "{version}");

    let new = installed::build_block_tables(&packed);
    let old = super::decode_block_tables(json);
    assert!(
        new.errors().is_empty() && old.errors().is_empty(),
        "{:?}",
        new.errors()
    );
    let ids =
        |tables: &super::BlockTables| -> BTreeSet<u32> { tables.blocks().into_iter().collect() };
    assert_eq!(ids(&new), ids(&old), "{version}");
    for block in ids(&old) {
        assert_eq!(
            shape(new.get(block)),
            shape(old.get(block)),
            "{version} {}",
            block_name(block)
        );
    }
    writeln!(
        std::io::stderr(),
        "DIGEST {version} blocks {:?} predicates {:?}",
        json_digest(&committed),
        json_digest(&predicates.into_iter().collect())
    )
    .unwrap();
}

fn check_others(version: GameVersion) {
    let packed = take(&OTHER_TABLES, version);
    let jar = jar_values(&packed.tables);
    assert!(jar_values(&packed.predicates).is_empty(), "{version}");

    let mut committed = BTreeMap::new();
    let entities = crate::embedded::loot_entities_json(version);
    let chests = crate::embedded::loot_chests_json(version);
    assert!(add_document(entities, &mut committed).is_empty());
    assert!(add_document(chests, &mut committed).is_empty());
    assert!(add_document(trial_chamber::TABLES_JSON, &mut committed).is_empty());
    hand_written(
        entity::GIFT_TABLES
            .iter()
            .chain(&entity::VILLAGER_GIFTS)
            .chain(&fishing::FISHING_TABLES)
            .chain(&trial_spawner::REWARD_TABLES),
        &mut committed,
    );
    assert_eq!(
        jar.keys().collect::<Vec<_>>(),
        committed.keys().collect::<Vec<_>>()
    );
    for (id, value) in &committed {
        if id == CHICKEN_LAY {
            // The jar's table picks the egg by the chicken's variant; the
            // hand-written one gave one plain egg.
            assert_ne!(&jar[id], value);
        } else if id == BRUSH_ARMADILLO {
            // Only the table type differs.
            let mut typed = value.clone();
            typed["type"] = Value::from("minecraft:entity_interact");
            assert_eq!(value["type"], "minecraft:archaeology");
            assert_eq!(jar[id], typed);
        } else {
            assert_eq!(&jar[id], value, "{version} {id}");
        }
    }

    let new = installed::build_entity_tables(&packed);
    let old = entity::decode_entity_tables(entities, chests);
    assert!(
        new.errors().is_empty() && old.errors().is_empty(),
        "{:?}",
        new.errors()
    );
    let sorted = |mut ids: Vec<String>| {
        ids.sort();
        ids
    };
    assert_eq!(sorted(new.ids()), sorted(old.ids()), "{version}");
    for id in old.ids() {
        if id == CHICKEN_LAY {
            assert_ne!(shape(new.get(&id)), shape(old.get(&id)));
        } else {
            assert_eq!(shape(new.get(&id)), shape(old.get(&id)), "{version} {id}");
        }
    }
    check_trial_chamber_and_rewards(version, &new);
    check_table_ids(version, &new);

    // The committed text, except for the two tables where the jar's stands.
    for id in [CHICKEN_LAY, BRUSH_ARMADILLO] {
        committed.insert(id.to_owned(), jar[id].clone());
    }
    writeln!(
        std::io::stderr(),
        "DIGEST {version} others {:?}",
        json_digest(&committed)
    )
    .unwrap();
}

fn check_trial_chamber_and_rewards(version: GameVersion, new: &entity::EntityTables) {
    let empty = Map::new();
    let decode = |text: &str| -> LootTable {
        decode_entity_table(&serde_json::from_str(text).unwrap(), &empty).unwrap()
    };
    let mut ids = trial_chamber::ids();
    ids.sort();
    let mut new_ids = new.trial_chamber_ids();
    new_ids.sort();
    assert_eq!(new_ids, ids, "{version}");
    for id in &ids {
        assert_eq!(
            shape(new.trial_chamber(id)),
            shape(trial_chamber::table(id)),
            "{version} {id}"
        );
        assert!(new.trial_chamber(id).is_some(), "{id}");
    }
    for (id, text) in trial_spawner::REWARD_TABLES {
        assert_eq!(
            shape(new.reward(id)),
            shape(Some(&decode(text))),
            "{version} {id}"
        );
        assert!(
            new.get(id).is_none() && new.trial_chamber(id).is_none(),
            "{id}"
        );
    }
    assert!(new.reward("minecraft:equipment/trial_chamber").is_none());
    assert!(
        new.trial_chamber("minecraft:chests/simple_dungeon")
            .is_none()
    );
}

fn check_table_ids(version: GameVersion, new: &entity::EntityTables) {
    let mut ids = new.ids();
    ids.extend(new.trial_chamber_ids());
    ids.extend(super::block_tables().blocks().into_iter().map(block_name));
    ids.sort();
    assert_eq!(ids, super::table_ids(), "{version}");
}

fn check_configs(version: GameVersion) {
    let block = TRIAL_SPAWNERS.take(version).expect("installed");
    let mut jar = registry::build(&block).unwrap();
    let mut old = trial_spawner::build_registry();
    jar.sort_by(|a, b| a.0.cmp(&b.0));
    old.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(jar.len(), 28);
    assert_eq!(jar, old, "{version}");
    let bytes = |config: &trial_spawner::TrialConfig| {
        to_network_bytes(&Tag::Compound(config.encode())).unwrap()
    };
    // Key order and number types: what a spawner saves.
    for ((id, a), (_, b)) in jar.iter().zip(&old) {
        assert_eq!(bytes(a), bytes(b), "{version} {id}");
    }
    writeln!(
        std::io::stderr(),
        "DIGEST {version} configs {:?}",
        digest(old.iter().map(|(id, config)| (id, bytes(config))))
    )
    .unwrap();
}

#[test]
fn jar_loot_equals_the_committed_tables() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for version in plank_data::game_version::ALL {
        plank_data::game_data::with_version(version, || {
            installed::validate_installed(version).unwrap();
            check_blocks(version);
            check_others(version);
            check_configs(version);
        });
    }
}
