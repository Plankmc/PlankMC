//! An id stored without a namespace names `minecraft`, wherever it is stored: items,
//! entities, effects, villager data, block states, block entities and loot table names.
//! Each case reads the same data with and without the namespace, in both releases, and
//! both readings must give the same thing.

use plank_data::GameVersion;
use plank_data::game_data::with_version;
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;
use plank_world::BlockEntity;

use crate::block_entity::template::saved_template_entity;
use crate::entity::nbt::{Decoded, decode, encode, take_passenger_records};

const VERSIONS: [GameVersion; 2] = [GameVersion::V26_3, GameVersion::V26_4];

fn install() {
    plank_mojang::testing::install_registries().expect("official server jar");
}

fn list(entries: impl IntoIterator<Item = Compound>) -> Tag {
    Tag::List(entries.into_iter().map(Tag::Compound).collect())
}

/// `id` with its namespace, or without it.
fn id(short: bool, path: &str) -> String {
    if short {
        path.to_owned()
    } else {
        format!("minecraft:{path}")
    }
}

fn item(short: bool, path: &str) -> Compound {
    Compound::new()
        .with("id", id(short, path))
        .with("count", 1_i32)
}

fn slot(short: bool, slot: i8, path: &str) -> Compound {
    item(short, path).with("Slot", Tag::Byte(slot))
}

fn entity(short: bool, path: &str) -> Compound {
    Compound::new()
        .with("id", id(short, path))
        .with(
            "Pos",
            Tag::List(vec![Tag::Double(0.5), Tag::Double(64.0), Tag::Double(0.5)]),
        )
        .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]))
}

fn saved(stored: &Compound) -> Option<Compound> {
    match decode(stored) {
        Decoded::Record(record) => encode(&record),
        Decoded::Opaque(_) => None,
    }
}

/// Every entity field that holds an id, as `(case, compound)`.
fn entity_cases(short: bool) -> Vec<(&'static str, Compound)> {
    let worn = |path: &str| item(short, path);
    let equipment = Compound::new()
        .with("mainhand", worn("iron_sword"))
        .with("head", worn("golden_helmet"));
    vec![
        ("pig", entity(short, "pig")),
        ("oak_boat", entity(short, "oak_boat")),
        ("marker", entity(short, "marker")),
        (
            "item",
            entity(short, "item").with("Item", item(short, "stone")),
        ),
        (
            "zombie equipment",
            entity(short, "zombie").with("equipment", equipment.clone()),
        ),
        (
            "armor stand equipment",
            entity(short, "armor_stand").with("equipment", equipment),
        ),
        (
            "item frame",
            entity(short, "item_frame").with("Item", item(short, "stone")),
        ),
        (
            "item display",
            entity(short, "item_display").with("item", item(short, "stone")),
        ),
        (
            "villager data",
            entity(short, "villager").with(
                "VillagerData",
                Compound::new()
                    .with("profession", id(short, "farmer"))
                    .with("type", id(short, "desert"))
                    .with("level", 2_i32),
            ),
        ),
        (
            "active effects",
            entity(short, "cow").with(
                "active_effects",
                list([Compound::new()
                    .with("id", id(short, "speed"))
                    .with("duration", 600_i32)]),
            ),
        ),
        (
            "carried block name",
            entity(short, "enderman").with("carriedBlockState", id(short, "gold_block")),
        ),
        (
            "carried block compound",
            entity(short, "enderman").with(
                "carriedBlockState",
                Compound::new().with("id", id(short, "gold_block")),
            ),
        ),
        (
            "arrow item and sound",
            entity(short, "arrow")
                .with("item", item(short, "tipped_arrow"))
                .with("SoundEvent", id(short, "entity.arrow.hit")),
        ),
        (
            "death loot table",
            entity(short, "pig").with("DeathLootTable", id(short, "chests/simple_dungeon")),
        ),
        (
            "chest minecart",
            entity(short, "chest_minecart").with(
                "Items",
                list([slot(short, 0, "stone"), slot(short, 5, "dirt")]),
            ),
        ),
        (
            "hopper minecart",
            entity(short, "hopper_minecart").with("Items", list([slot(short, 0, "stone")])),
        ),
        (
            "chest boat",
            entity(short, "oak_chest_boat").with("Items", list([slot(short, 0, "stone")])),
        ),
        (
            "minecart loot table",
            entity(short, "chest_minecart").with("LootTable", id(short, "chests/simple_dungeon")),
        ),
        (
            "donkey cargo",
            entity(short, "donkey")
                .with("ChestedHorse", Tag::Byte(1))
                .with("Items", list([slot(short, 0, "stone")])),
        ),
    ]
}

#[test]
fn entities_read_ids_without_a_namespace() {
    install();
    for version in VERSIONS {
        with_version(version, || {
            let mut wrong = Vec::new();
            for ((case, long), (_, short)) in entity_cases(false).iter().zip(entity_cases(true)) {
                let expected = saved(long);
                assert!(expected.is_some(), "{version} {case}: {long:?}");
                let found = saved(&short);
                if found != expected {
                    wrong.push(format!("{case}: {found:?}\n    expected {expected:?}"));
                }
            }
            assert!(wrong.is_empty(), "{version}:\n{}", wrong.join("\n"));
        });
    }
}

#[test]
fn a_passenger_without_a_namespace_rides() {
    install();
    for version in VERSIONS {
        with_version(version, || {
            for short in [false, true] {
                let stored =
                    entity(short, "pig").with("Passengers", list([entity(short, "chicken")]));
                let Decoded::Record(mut record) = decode(&stored) else {
                    panic!("{version} short={short}: the vehicle stayed opaque");
                };
                let mut random = crate::util::java_random::JavaRandom::new(0);
                let riders = take_passenger_records(&mut record, &mut random);
                assert_eq!(riders.len(), 1, "{version} short={short}");
            }
        });
    }
}

/// Invalid ids stay unknown, and so does an id only the other release has.
#[test]
fn other_ids_stay_unknown() {
    install();
    for version in VERSIONS {
        with_version(version, || {
            for bad in ["Pig", "minecraft:Pig", "p ig", "mod:pig"] {
                let stored = entity(false, "pig").with("id", bad);
                assert!(
                    matches!(decode(&stored), Decoded::Opaque(kept) if kept == stored),
                    "{version} {bad}"
                );
            }
        });
    }
    with_version(GameVersion::V26_3, || {
        let stored = entity(true, "frostbite");
        assert!(matches!(decode(&stored), Decoded::Opaque(kept) if kept == stored));
        let ice_ball = plank_items::ItemSlot::from_nbt(&item(true, "ice_ball"));
        assert!(ice_ball.is_locked(), "{ice_ball:?}");
    });
    with_version(GameVersion::V26_4, || {
        let ice_ball = plank_items::ItemSlot::from_nbt(&item(true, "ice_ball"));
        assert!(!ice_ball.is_locked(), "{ice_ball:?}");
    });
}

/// Every block entity that holds items, as `(type, data)`.
fn container_cases(short: bool) -> Vec<(&'static str, Compound)> {
    let items = |path: &str| Compound::new().with("Items", list([slot(short, 0, path)]));
    let mut cases: Vec<(&'static str, Compound)> = [
        "chest",
        "trapped_chest",
        "barrel",
        "shulker_box",
        "dispenser",
        "dropper",
        "hopper",
        "furnace",
        "smoker",
        "blast_furnace",
        "brewing_stand",
        "crafter",
        "campfire",
        "shelf",
    ]
    .into_iter()
    .map(|kind| (kind, items("stone")))
    .collect();
    cases.push(("chiseled_bookshelf", items("book")));
    cases.push((
        "lectern",
        Compound::new().with("Book", item(short, "writable_book")),
    ));
    cases.push((
        "jukebox",
        Compound::new().with("RecordItem", item(short, "music_disc_13")),
    ));
    cases.push((
        "decorated_pot",
        Compound::new().with("item", item(short, "stone")),
    ));
    cases
}

fn kind_id(kind: &str) -> u32 {
    plank_items::registry::id_of("minecraft:block_entity_type", &format!("minecraft:{kind}"))
        .unwrap_or_else(|| panic!("unknown block entity type {kind}"))
}

#[test]
fn containers_read_ids_without_a_namespace() {
    install();
    for version in VERSIONS {
        with_version(version, || {
            let mut wrong = Vec::new();
            for ((kind, long), (_, short)) in container_cases(false)
                .into_iter()
                .zip(container_cases(true))
            {
                let mut block = BlockEntity::new_at(kind_id(kind), 0, 64, 0).unwrap();
                for (key, value) in short.iter() {
                    block.nbt.insert(key, value.clone());
                }
                if crate::loot::drops::holds_locked_stack(&block) {
                    wrong.push(format!("{kind}: locked"));
                }
                let pos = BlockPos::new(0, 64, 0);
                let expected = saved_template_entity(kind_id(kind), &long, pos);
                let found = saved_template_entity(kind_id(kind), &short, pos);
                if found != expected {
                    wrong.push(format!("{kind}: {found:?}\n    expected {expected:?}"));
                }
            }
            assert!(wrong.is_empty(), "{version}:\n{}", wrong.join("\n"));
        });
    }
}

#[test]
fn block_entity_names_are_saved_with_their_namespace() {
    install();
    let pos = BlockPos::new(0, 64, 0);
    let cases = |short: bool| {
        vec![
            (
                "chest",
                Compound::new().with("LootTable", id(short, "chests/simple_dungeon")),
            ),
            (
                "decorated_pot",
                Compound::new().with("LootTable", id(short, "chests/simple_dungeon")),
            ),
            (
                "skull",
                Compound::new().with("note_block_sound", id(short, "block.note_block.harp")),
            ),
            (
                "furnace",
                Compound::new().with(
                    "RecipesUsed",
                    Compound::new().with(id(short, "iron_ingot_from_smelting_raw_iron"), 2_i32),
                ),
            ),
            (
                "trial_spawner",
                Compound::new().with("normal_config", id(short, "trial_chamber/breeze/normal")),
            ),
            (
                "vault",
                Compound::new().with(
                    "config",
                    Compound::new()
                        .with("loot_table", id(short, "chests/trial_chambers/reward"))
                        .with("key_item", item(short, "trial_key")),
                ),
            ),
            (
                "beacon",
                Compound::new().with("primary_effect", id(short, "speed")),
            ),
        ]
    };
    for version in VERSIONS {
        with_version(version, || {
            let mut wrong = Vec::new();
            for ((kind, long), (_, short)) in cases(false).into_iter().zip(cases(true)) {
                let expected = saved_template_entity(kind_id(kind), &long, pos);
                let found = saved_template_entity(kind_id(kind), &short, pos);
                if found != expected {
                    wrong.push(format!("{kind}: {found:?}\n    expected {expected:?}"));
                }
            }
            assert!(wrong.is_empty(), "{version}:\n{}", wrong.join("\n"));
        });
    }
}

#[test]
fn loot_tables_and_types_are_found_without_a_namespace() {
    install();
    for version in VERSIONS {
        with_version(version, || {
            for table in ["chests/simple_dungeon", "blocks/stone", "entities/pig"] {
                assert!(
                    crate::loot::table_by_id(table).is_some(),
                    "{version} {table}"
                );
            }
            assert!(
                crate::loot::entity::entity_table("chests/simple_dungeon").is_some(),
                "{version}"
            );
            assert_eq!(
                crate::entity::types::type_id("bee"),
                crate::entity::types::type_id("minecraft:bee"),
                "{version}"
            );
        });
    }
}

#[test]
fn saved_positions_and_shoulders_read_names_without_a_namespace() {
    install();
    let global = |short: bool| {
        Compound::new()
            .with("dimension", id(short, "overworld"))
            .with("pos", Tag::IntArray(vec![1, 2, 3]))
    };
    let respawn = |short: bool| {
        crate::living::respawn::RespawnData::from_nbt(
            &Compound::new()
                .with("respawn", global(short))
                .with("LastDeathLocation", global(short)),
        )
    };
    assert_eq!(respawn(true), respawn(false));

    let brain = |short: bool| {
        use crate::entity::ai::brain::{Brain, memory::MemoryId, nbt};
        let mut brain = Brain::default();
        brain.memories.register(MemoryId::Home);
        let memories = Compound::new().with(
            "minecraft:home",
            Compound::new().with("value", global(short)),
        );
        assert!(nbt::decode(
            &Compound::new().with("memories", memories),
            &mut brain
        ));
        nbt::encode(Some(&brain))
    };
    assert_eq!(brain(true), brain(false));

    let parrot = |short: bool| {
        crate::entity::mob::shoulder::ShoulderData::parrot_variant(
            &Compound::new()
                .with("id", id(short, "parrot"))
                .with("Variant", 3_i32),
        )
    };
    assert_eq!(parrot(false), Some(3));
    assert_eq!(parrot(true), Some(3));
}
