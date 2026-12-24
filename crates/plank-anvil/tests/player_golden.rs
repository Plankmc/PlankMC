//! Player files against the golden fixtures written by Paper 26.3 (R60-R65, GP5).
//!
//! Every test works on a copy of `worlds/flat` (or an empty folder), never on the committed
//! fixtures. The two real players are:
//!
//! * `DiffJoin` (offline UUID `201f0b0e-…`): a live player with 49 top-level keys and a
//!   `.dat_old` from its previous session;
//! * `Bot04` (offline UUID `05c509a1-…`): a dead player (`Health` 0, `DeathTime` 20) with 52
//!   top-level keys and no `.dat_old`.

// Helpers outside `#[test]` functions panic on unexpected I/O just like the tests do.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flate2::Compression;
use flate2::write::GzEncoder;
use plank_anvil::nbt_file::{encode_gzip_nbt, read_gzip_nbt};
use plank_anvil::player::{extract_stored, load_player, merge_player, save_player};
use plank_anvil::{NbtFileError, WorldPaths};
use plank_nbt::{Compound, Tag};
use plank_ports::{
    LevelId, PlayerData, PlayerFields, PlayerItems, PlayerLoadRequest, PlayerLoadResult,
    PlayerSave, SideFiles, StoredAbilities,
};
use plank_types::offline_uuid;
use tempfile::TempDir;
use uuid::Uuid;

const DIFFJOIN: &str = "201f0b0e-bde0-323f-9155-8fbd93ba7e75";
const BOT04: &str = "05c509a1-4bd3-3c50-be6a-1186f5ad3ddf";
/// The overworld UUID of the reference world (`paper/metadata.dat`).
const WORLD: &str = "c56c6bc4-95b6-4870-a54c-0a81c3b0d62d";
/// The name of corruption backups made at [`now`].
const STAMP: &str = "_corrupted_2023-11-14_22-13-20";

/// The top-level keys a save owns (R64); every other key must survive a merge unchanged.
const OWNED: [&str; 19] = [
    "Pos",
    "Rotation",
    "Motion",
    "OnGround",
    "fall_distance",
    "Dimension",
    "playerGameType",
    "previousPlayerGameType",
    "abilities",
    "SelectedItemSlot",
    "DataVersion",
    "UUID",
    "WorldUUIDMost",
    "WorldUUIDLeast",
    "bukkit",
    "Paper",
    "Health",
    "DeathTime",
    "RootVehicle",
];

fn uuid(text: &str) -> Uuid {
    Uuid::parse_str(text).unwrap()
}

fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_700_000_000)
}

/// A copy of the flat fixture world.
fn flat_world() -> (TempDir, WorldPaths) {
    let (temp, world) = common::copy_fixture("worlds/flat").unwrap();
    (temp, WorldPaths::new(world))
}

fn offline(name: &str) -> PlayerLoadRequest {
    PlayerLoadRequest {
        uuid: offline_uuid(name),
        name: name.to_owned(),
        online_mode: false,
    }
}

fn player_file(paths: &WorldPaths, name: &str) -> PathBuf {
    paths.players_dir().join(name)
}

fn loaded(result: PlayerLoadResult) -> PlayerData {
    match result {
        PlayerLoadResult::Loaded(data) => *data,
        other => panic!("expected Loaded, got {other:?}"),
    }
}

/// Every file under `dir` (recursively, `/`-separated relative names) with its bytes.
fn snapshot(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                out.insert(relative(root, &path) + "/", Vec::new());
                walk(root, &path, out);
            } else {
                out.insert(relative(root, &path), fs::read(&path).unwrap());
            }
        }
    }
    fn relative(root: &Path, path: &Path) -> String {
        path.strip_prefix(root)
            .unwrap()
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/")
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

fn names(dir: &Path) -> Vec<String> {
    snapshot(dir).into_keys().collect()
}

fn write_player(path: &Path, doc: &Compound) {
    fs::write(path, encode_gzip_nbt(doc).unwrap()).unwrap();
}

fn read_player(path: &Path) -> Compound {
    read_gzip_nbt(path).unwrap().unwrap()
}

fn with_data_version(mut doc: Compound, version: i32) -> Compound {
    doc.insert("DataVersion", version);
    doc
}

fn keys(doc: &Compound) -> Vec<String> {
    doc.iter().map(|(k, _)| k.to_owned()).collect()
}

fn doubles(values: [f64; 3]) -> Tag {
    Tag::List(values.iter().map(|&v| Tag::Double(v)).collect())
}

fn creative_fields() -> PlayerFields {
    PlayerFields {
        dimension: LevelId::OVERWORLD,
        pos: [100.5, -60.0, 100.5],
        rotation: [45.0, -10.0],
        motion: [0.0; 3],
        fall_distance: 0.0,
        on_ground: false,
        game_type: 1,
        previous_game_type: Some(0),
        abilities: StoredAbilities {
            invulnerable: true,
            flying: true,
            may_fly: true,
            instabuild: true,
            may_build: true,
            fly_speed: 0.05,
            walk_speed: 0.1,
        },
        selected_slot: 3,
        health_reset: false,
        items: None,
        recipe_book: None,
        stats_json: None,
        advancements_json: None,
    }
}

fn save_of(data: &PlayerData, name: &str, fields: PlayerFields) -> PlayerSave {
    PlayerSave {
        raw: Some(Arc::clone(&data.raw)),
        fields,
        name: name.to_owned(),
        world_uuid: Some(uuid(WORLD)),
        login_ms: 1_800_000_000_000,
    }
}

/// The compounds a save writes into, with the children it owns there (`bukkit.firstPlayed` is
/// only written when absent, so an existing value must be kept).
const OWNED_CHILDREN: [(&str, &[&str]); 3] = [
    ("bukkit", &["lastKnownName", "lastPlayed"]),
    ("Paper", &["LastLogin", "LastSeen"]),
    (
        "abilities",
        &[
            "invulnerable",
            "flying",
            "mayfly",
            "instabuild",
            "mayBuild",
            "flySpeed",
            "walkSpeed",
        ],
    ),
];

/// Asserts that every top-level key of `original` that a save does not own is in `merged`
/// with the same value, and that the non-owned children of `bukkit`, `Paper` and `abilities`
/// are unchanged.
fn assert_non_owned_kept(original: &Compound, merged: &Compound) {
    for (key, value) in original.iter() {
        if OWNED.contains(&key) {
            continue;
        }
        assert_eq!(merged.get(key), Some(value), "non-owned key {key}");
    }
    for (parent, owned) in OWNED_CHILDREN {
        let Some(children) = original.compound(parent) else {
            continue;
        };
        let merged_children = merged.compound(parent).unwrap();
        for (key, value) in children.iter() {
            if owned.contains(&key) {
                continue;
            }
            assert_eq!(merged_children.get(key), Some(value), "{parent}.{key}");
        }
    }
}

#[test]
#[allow(clippy::float_cmp)] // values stored by Paper, compared exactly
fn diffjoin_parses() {
    let (_temp, paths) = flat_world();
    let before = snapshot(&paths.players_dir());
    let data = loaded(load_player(&paths, &offline("DiffJoin"), now()));
    assert_eq!(data.raw.len(), 49);
    assert_eq!(data.raw.int("DataVersion"), Some(5023));
    let stored = &data.stored;
    assert_eq!(stored.pos, Some([7.5, -60.0, -6.5]));
    assert_eq!(stored.rotation, Some([0.0, 0.0]));
    let motion = stored.motion.unwrap();
    assert_eq!([motion[0], motion[2]], [0.0, 0.0]);
    assert!(motion[1] < 0.0 && motion[1] > -1.0, "{motion:?}");
    assert!(stored.on_ground);
    assert_eq!(stored.dimension.as_deref(), Some("minecraft:overworld"));
    assert_eq!(stored.world_uuid, Some(uuid(WORLD)));
    assert_eq!(stored.game_type, Some(0));
    assert_eq!(stored.previous_game_type, None);
    assert_eq!(stored.abilities, StoredAbilities::default());
    assert_eq!(stored.selected_slot, 0);
    assert_eq!(stored.health, Some(20.0));
    assert_eq!(stored.last_death_location, None);
    assert_eq!(stored.portal_cooldown, 0);
    assert_eq!(extract_stored(&data.raw), data.stored);
    // The raw document is the file's root, unchanged.
    let file = read_player(&player_file(&paths, &format!("{DIFFJOIN}.dat")));
    assert_eq!(*data.raw, file);
    // Loading touches nothing.
    assert_eq!(snapshot(&paths.players_dir()), before);
}

#[test]
#[allow(clippy::float_cmp)] // values stored by Paper, compared exactly
fn bot04_parses() {
    let (_temp, paths) = flat_world();
    let data = loaded(load_player(&paths, &offline("Bot04"), now()));
    assert_eq!(data.raw.len(), 52);
    assert_eq!(data.raw.get("DeathTime"), Some(&Tag::Short(20)));
    let stored = &data.stored;
    assert_eq!(stored.health, Some(0.0));
    let pos = stored.pos.unwrap();
    assert_eq!(pos[1], -60.0);
    assert_eq!(
        stored.last_death_location,
        Some(("minecraft:overworld".to_owned(), [-4, -60, -8]))
    );
    assert_eq!(stored.world_uuid, Some(uuid(WORLD)));
    assert_eq!(stored.game_type, Some(0));
    assert_eq!(stored.dimension.as_deref(), Some("minecraft:overworld"));
}

#[test]
#[allow(clippy::float_cmp)] // exact constants
fn merge_keeps_every_non_owned_key() {
    // GP5.
    let (_temp, paths) = flat_world();
    let data = loaded(load_player(&paths, &offline("DiffJoin"), now()));
    let original = Arc::clone(&data.raw);
    let save = save_of(&data, "DiffJoin", creative_fields());
    let merged = merge_player(&save, uuid(DIFFJOIN), 1_800_000_123_456);

    assert_non_owned_kept(&original, &merged);
    // Every original key is still there, in its place; the one new key is appended.
    let original_keys = keys(&original);
    let merged_keys = keys(&merged);
    assert_eq!(merged_keys[..original_keys.len()], original_keys[..]);
    assert_eq!(
        merged_keys[original_keys.len()..],
        ["previousPlayerGameType"]
    );

    // Owned keys hold the saved values with vanilla's tag types.
    assert_eq!(merged.get("Pos"), Some(&doubles([100.5, -60.0, 100.5])));
    assert_eq!(
        merged.get("Rotation"),
        Some(&Tag::List(vec![Tag::Float(45.0), Tag::Float(-10.0)]))
    );
    assert_eq!(merged.get("Motion"), Some(&doubles([0.0; 3])));
    assert_eq!(merged.get("fall_distance"), Some(&Tag::Double(0.0)));
    assert_eq!(merged.get("OnGround"), Some(&Tag::Byte(0)));
    assert_eq!(
        merged.get("Dimension"),
        Some(&Tag::from("minecraft:overworld"))
    );
    assert_eq!(merged.get("playerGameType"), Some(&Tag::Int(1)));
    assert_eq!(merged.get("previousPlayerGameType"), Some(&Tag::Int(0)));
    assert_eq!(merged.get("SelectedItemSlot"), Some(&Tag::Int(3)));
    assert_eq!(merged.get("DataVersion"), Some(&Tag::Int(5023)));
    assert_eq!(merged.get("UUID"), original.get("UUID"));
    assert_eq!(merged.get("WorldUUIDMost"), original.get("WorldUUIDMost"));
    assert_eq!(merged.get("WorldUUIDLeast"), original.get("WorldUUIDLeast"));
    let abilities = merged.compound("abilities").unwrap();
    assert_eq!(
        keys(abilities).len(),
        7,
        "the abilities compound keeps exactly its 7 keys"
    );
    for flag in ["invulnerable", "flying", "mayfly", "instabuild", "mayBuild"] {
        assert_eq!(abilities.get(flag), Some(&Tag::Byte(1)), "{flag}");
    }
    assert_eq!(abilities.get("flySpeed"), Some(&Tag::Float(0.05)));
    assert_eq!(abilities.get("walkSpeed"), Some(&Tag::Float(0.1)));
    // Without a health reset, health and death time are the loaded ones.
    assert_eq!(merged.get("Health"), original.get("Health"));
    assert_eq!(merged.get("DeathTime"), original.get("DeathTime"));
}

#[test]
fn keys_whose_value_is_none_are_removed() {
    let (_temp, paths) = flat_world();
    let data = loaded(load_player(&paths, &offline("DiffJoin"), now()));
    let mut raw = (*data.raw).clone();
    raw.insert("previousPlayerGameType", 2i32);
    let mut fields = creative_fields();
    fields.previous_game_type = None;
    let save = PlayerSave {
        raw: Some(Arc::new(raw.clone())),
        fields,
        name: "DiffJoin".to_owned(),
        world_uuid: None,
        login_ms: 1,
    };
    let merged = merge_player(&save, uuid(DIFFJOIN), 2);
    for key in ["previousPlayerGameType", "WorldUUIDMost", "WorldUUIDLeast"] {
        assert!(raw.contains_key(key));
        assert!(!merged.contains_key(key), "{key} must be removed");
    }
    assert_non_owned_kept(&raw, &merged);
    assert_eq!(merged.len(), raw.len() - 3);
}

#[test]
fn timestamps_follow_craftbukkit() {
    let (_temp, paths) = flat_world();
    let data = loaded(load_player(&paths, &offline("DiffJoin"), now()));
    let original_bukkit = data.raw.compound("bukkit").unwrap().clone();
    let save = save_of(&data, "DiffJoin", creative_fields());
    let merged = merge_player(&save, uuid(DIFFJOIN), 1_800_000_999_000);

    let bukkit = merged.compound("bukkit").unwrap();
    assert_eq!(
        bukkit.get("lastPlayed"),
        Some(&Tag::Long(1_800_000_999_000))
    );
    assert_eq!(bukkit.get("lastKnownName"), Some(&Tag::from("DiffJoin")));
    // `firstPlayed` is only written when absent.
    assert_eq!(
        bukkit.get("firstPlayed"),
        original_bukkit.get("firstPlayed")
    );
    assert_eq!(keys(bukkit), keys(&original_bukkit));
    let paper = merged.compound("Paper").unwrap();
    assert_eq!(paper.get("LastLogin"), Some(&Tag::Long(1_800_000_000_000)));
    assert_eq!(paper.get("LastSeen"), Some(&Tag::Long(1_800_000_999_000)));

    // A renamed player gets the new name; a document without `bukkit.firstPlayed` gets the
    // login time.
    let mut raw = (*data.raw).clone();
    raw.compound_mut("bukkit").unwrap().remove("firstPlayed");
    let renamed = PlayerSave {
        raw: Some(Arc::new(raw)),
        name: "Renamed".to_owned(),
        ..save
    };
    let merged = merge_player(&renamed, uuid(DIFFJOIN), 5);
    let bukkit = merged.compound("bukkit").unwrap();
    assert_eq!(bukkit.get("lastKnownName"), Some(&Tag::from("Renamed")));
    assert_eq!(
        bukkit.get("firstPlayed"),
        Some(&Tag::Long(1_800_000_000_000))
    );
}

#[test]
fn a_health_reset_writes_full_health_and_keeps_every_key() {
    // GP5 for the dead Bot04 (e2e 7): Health 20f, DeathTime 0s, all 52 keys.
    let (_temp, paths) = flat_world();
    let data = loaded(load_player(&paths, &offline("Bot04"), now()));
    let mut fields = creative_fields();
    fields.game_type = 0;
    fields.previous_game_type = None;
    fields.abilities = StoredAbilities::default();
    fields.health_reset = true;
    let save = save_of(&data, "Bot04", fields.clone());
    let merged = merge_player(&save, uuid(BOT04), 7);
    assert_eq!(merged.get("Health"), Some(&Tag::Float(20.0)));
    assert_eq!(merged.get("DeathTime"), Some(&Tag::Short(0)));
    assert_eq!(merged.len(), 52);
    assert_eq!(keys(&merged), keys(&data.raw));
    assert_non_owned_kept(&data.raw, &merged);
    // The death location stays (vanilla keeps it across a respawn).
    assert_eq!(
        merged.get("LastDeathLocation"),
        data.raw.get("LastDeathLocation")
    );

    // Without the reset, the dead player stays dead.
    fields.health_reset = false;
    let merged = merge_player(&save_of(&data, "Bot04", fields), uuid(BOT04), 7);
    assert_eq!(merged.get("Health"), Some(&Tag::Float(0.0)));
    assert_eq!(merged.get("DeathTime"), Some(&Tag::Short(20)));
}

/// The item keys a save owns when it carries items (M7 D19).
const ITEM_KEYS: [&str; 4] = ["Inventory", "EnderItems", "equipment", "recipeBook"];

/// The item fields of a save that hands back exactly what was loaded.
fn items_as_loaded(data: &PlayerData) -> PlayerItems {
    PlayerItems {
        inventory: data.stored.inventory.clone(),
        ender_items: data.stored.ender_items.clone(),
        equipment: data.stored.equipment.clone(),
    }
}

#[test]
fn stored_items_are_the_raw_entries() {
    for name in ["DiffJoin", "Bot04"] {
        let (_temp, paths) = flat_world();
        let data = loaded(load_player(&paths, &offline(name), now()));
        let raw_list = |key: &str| -> Vec<Compound> {
            data.raw
                .list(key)
                .unwrap_or_default()
                .iter()
                .map(|tag| tag.as_compound().unwrap().clone())
                .collect()
        };
        assert_eq!(data.stored.inventory, raw_list("Inventory"), "{name}");
        assert_eq!(data.stored.ender_items, raw_list("EnderItems"), "{name}");
        assert_eq!(
            data.stored.equipment.as_ref(),
            data.raw.compound("equipment"),
            "{name}"
        );
        assert_eq!(
            data.stored.recipe_book.as_ref(),
            data.raw.compound("recipeBook"),
            "{name}"
        );
        // Paper writes both lists (even empty) and the recipe book for every player.
        assert!(data.raw.list("Inventory").is_some(), "{name}");
        assert!(data.raw.list("EnderItems").is_some(), "{name}");
        assert!(data.stored.recipe_book.is_some(), "{name}");
    }
}

#[test]
fn owned_items_handed_back_unchanged_keep_every_key() {
    // GP5 with the item keys owned: a save that carries the loaded items back writes the same
    // values, and every key it does not own is kept.
    for (name, id) in [("DiffJoin", DIFFJOIN), ("Bot04", BOT04)] {
        let (_temp, paths) = flat_world();
        let data = loaded(load_player(&paths, &offline(name), now()));
        let mut fields = creative_fields();
        fields.items = Some(items_as_loaded(&data));
        fields.recipe_book = data.stored.recipe_book.clone();
        let merged = merge_player(&save_of(&data, name, fields), uuid(id), 9);
        assert_non_owned_kept(&data.raw, &merged);
        for key in ITEM_KEYS {
            assert_eq!(merged.get(key), data.raw.get(key), "{name}: {key}");
        }
        let original_keys = keys(&data.raw);
        assert_eq!(keys(&merged)[..original_keys.len()], original_keys[..]);
    }
}

#[test]
fn owned_items_replace_the_loaded_ones() {
    let (_temp, paths) = flat_world();
    let data = loaded(load_player(&paths, &offline("DiffJoin"), now()));
    let stack = |slot: i8, id: &str, count: i32| {
        Compound::new()
            .with("Slot", slot)
            .with("id", id)
            .with("count", count)
    };
    let mut fields = creative_fields();
    fields.items = Some(PlayerItems {
        inventory: vec![
            stack(0, "minecraft:stone", 64),
            stack(35, "minecraft:dirt", 3),
        ],
        ender_items: vec![stack(26, "minecraft:diamond", 1)],
        equipment: Some(Compound::new().with("offhand", stack(0, "minecraft:shield", 1))),
    });
    let merged = merge_player(&save_of(&data, "DiffJoin", fields), uuid(DIFFJOIN), 9);
    let without_items = |doc: &Compound| {
        let mut doc = doc.clone();
        for key in &ITEM_KEYS[..3] {
            doc.remove(key);
        }
        doc
    };
    assert_non_owned_kept(&without_items(&data.raw), &without_items(&merged));
    let back = extract_stored(&merged);
    assert_eq!(back.inventory.len(), 2);
    assert_eq!(back.inventory[1].string("id"), Some("minecraft:dirt"));
    assert_eq!(back.ender_items[0].byte("Slot"), Some(26));
    assert!(back.equipment.unwrap().contains_key("offhand"));
    // The recipe book was not handed over: it stays as loaded.
    assert_eq!(merged.get("recipeBook"), data.raw.get("recipeBook"));

    // Emptied items: lists are written empty, equipment is removed.
    let mut fields = creative_fields();
    fields.items = Some(PlayerItems::default());
    let merged = merge_player(&save_of(&data, "DiffJoin", fields), uuid(DIFFJOIN), 9);
    assert_eq!(merged.get("Inventory"), Some(&Tag::List(Vec::new())));
    assert_eq!(merged.get("EnderItems"), Some(&Tag::List(Vec::new())));
    assert_eq!(merged.get("equipment"), None);
}

#[test]
#[allow(clippy::float_cmp)] // exact round trip
fn save_rotates_and_leaves_no_temporary_files() {
    let (_temp, paths) = flat_world();
    let players = paths.players_dir();
    let dat = player_file(&paths, &format!("{DIFFJOIN}.dat"));
    let dat_old = player_file(&paths, &format!("{DIFFJOIN}.dat_old"));
    let original = fs::read(&dat).unwrap();
    let names_before = names(&players);

    let data = loaded(load_player(&paths, &offline("DiffJoin"), now()));
    let save = save_of(&data, "DiffJoin", creative_fields());
    save_player(&paths, uuid(DIFFJOIN), &save, 1_800_000_500_000).unwrap();

    // The previous `.dat` became `.dat_old`, byte for byte; nothing else appeared.
    assert_eq!(fs::read(&dat_old).unwrap(), original);
    assert_eq!(names(&players), names_before);
    let first = fs::read(&dat).unwrap();
    assert_eq!(first[..10], [0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff]);
    assert_eq!(
        read_player(&dat),
        merge_player(&save, uuid(DIFFJOIN), 1_800_000_500_000)
    );

    // The saved file loads back with the saved values.
    let back = loaded(load_player(&paths, &offline("DiffJoin"), now()));
    assert_eq!(back.stored.pos, Some([100.5, -60.0, 100.5]));
    assert_eq!(back.stored.rotation, Some([45.0, -10.0]));
    assert_eq!(back.stored.motion, Some([0.0; 3]));
    assert!(!back.stored.on_ground);
    assert_eq!(back.stored.game_type, Some(1));
    assert_eq!(back.stored.previous_game_type, Some(0));
    assert_eq!(back.stored.abilities, creative_fields().abilities);
    assert_eq!(back.stored.selected_slot, 3);
    assert_eq!(back.stored.world_uuid, Some(uuid(WORLD)));
    assert_eq!(back.raw.len(), 50);

    // A second save rotates again and still leaves no temporary file.
    let second = save_of(&back, "DiffJoin", creative_fields());
    save_player(&paths, uuid(DIFFJOIN), &second, 1_800_000_600_000).unwrap();
    assert_eq!(fs::read(&dat_old).unwrap(), first);
    assert_eq!(names(&players), names_before);
}

#[test]
fn a_new_player_is_saved_without_a_backup() {
    let temp = tempfile::tempdir().unwrap();
    let paths = WorldPaths::new(temp.path());
    let request = offline("Newcomer");
    assert_eq!(
        load_player(&paths, &request, now()),
        PlayerLoadResult::NotFound {
            side_files: SideFiles::default(),
        }
    );
    let save = PlayerSave {
        raw: None,
        fields: creative_fields(),
        name: "Newcomer".to_owned(),
        world_uuid: Some(uuid(WORLD)),
        login_ms: 10,
    };
    save_player(&paths, request.uuid, &save, 20).unwrap();
    assert_eq!(
        names(&paths.players_dir()),
        [format!("{}.dat", request.uuid)]
    );
    let back = loaded(load_player(&paths, &request, now()));
    assert_eq!(back.stored.pos, Some([100.5, -60.0, 100.5]));
    assert_eq!(back.stored.world_uuid, Some(uuid(WORLD)));
    let bukkit = back.raw.compound("bukkit").unwrap();
    assert_eq!(bukkit.long("firstPlayed"), Some(10));
    assert_eq!(bukkit.long("lastPlayed"), Some(20));
    let (words, _) = request.uuid.as_bytes().as_chunks::<4>();
    let ints: Vec<i32> = words.iter().map(|&w| i32::from_be_bytes(w)).collect();
    assert_eq!(back.raw.int_array("UUID"), Some(&ints[..]));
}

#[test]
fn a_corrupt_dat_is_backed_up_then_dat_old_is_read() {
    let (_temp, paths) = flat_world();
    let dat = player_file(&paths, &format!("{DIFFJOIN}.dat"));
    let dat_old = player_file(&paths, &format!("{DIFFJOIN}.dat_old"));
    fs::write(&dat, b"definitely not gzip").unwrap();
    let old_bytes = fs::read(&dat_old).unwrap();

    let data = loaded(load_player(&paths, &offline("DiffJoin"), now()));
    assert_eq!(*data.raw, read_player(&dat_old));
    let backup = player_file(&paths, &format!("{DIFFJOIN}{STAMP}.dat"));
    assert_eq!(fs::read(&backup).unwrap(), b"definitely not gzip");
    // Both originals are left as they were.
    assert_eq!(fs::read(&dat).unwrap(), b"definitely not gzip");
    assert_eq!(fs::read(&dat_old).unwrap(), old_bytes);
}

#[test]
fn a_corrupt_dat_with_a_refused_dat_old_is_refused() {
    let (_temp, paths) = flat_world();
    let players = paths.players_dir();
    let dat = player_file(&paths, &format!("{DIFFJOIN}.dat"));
    let dat_old = player_file(&paths, &format!("{DIFFJOIN}.dat_old"));
    // A truncated gzip stream: damaged content.
    let mut truncated = fs::read(&dat).unwrap();
    truncated.truncate(40);
    fs::write(&dat, &truncated).unwrap();
    write_player(&dat_old, &with_data_version(read_player(&dat_old), 4903));
    let mut before = snapshot(&players);

    let result = load_player(&paths, &offline("DiffJoin"), now());
    assert_eq!(
        result,
        PlayerLoadResult::Refused {
            data_version: Some(4903),
            side_files: SideFiles::default(),
        }
    );
    // Both files are unchanged; the only new file is the backup of `.dat`.
    before.insert(format!("{DIFFJOIN}{STAMP}.dat"), truncated);
    assert_eq!(snapshot(&players), before);
}

#[test]
fn corrupt_dat_and_dat_old_are_both_backed_up() {
    let (_temp, paths) = flat_world();
    let players = paths.players_dir();
    let dat = player_file(&paths, &format!("{DIFFJOIN}.dat"));
    let dat_old = player_file(&paths, &format!("{DIFFJOIN}.dat_old"));
    fs::write(&dat, b"broken current").unwrap();
    // A valid gzip stream of something that is not NBT: a compound tag cut off before its
    // name.
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&[0x0a, 0x00]).unwrap();
    let not_nbt = encoder.finish().unwrap();
    fs::write(&dat_old, &not_nbt).unwrap();
    let mut before = snapshot(&players);

    let result = load_player(&paths, &offline("DiffJoin"), now());
    assert!(
        matches!(result, PlayerLoadResult::Corrupt { .. }),
        "{result:?}"
    );
    before.insert(format!("{DIFFJOIN}{STAMP}.dat"), b"broken current".to_vec());
    before.insert(format!("{DIFFJOIN}{STAMP}.dat_old"), not_nbt);
    assert_eq!(snapshot(&players), before);

    // A corrupt `.dat_old` alone is backed up too.
    let (_temp, paths) = flat_world();
    let players = paths.players_dir();
    fs::remove_file(player_file(&paths, &format!("{DIFFJOIN}.dat"))).unwrap();
    fs::write(
        player_file(&paths, &format!("{DIFFJOIN}.dat_old")),
        b"broken old",
    )
    .unwrap();
    let result = load_player(&paths, &offline("DiffJoin"), now());
    assert!(
        matches!(result, PlayerLoadResult::Corrupt { .. }),
        "{result:?}"
    );
    assert_eq!(
        fs::read(players.join(format!("{DIFFJOIN}{STAMP}.dat_old"))).unwrap(),
        b"broken old"
    );
}

#[test]
fn an_unreadable_dat_is_unavailable_and_nothing_is_backed_up() {
    // A folder where the file is expected fails to open with a non-NotFound error on every
    // system (§7.1 portability).
    let (_temp, paths) = flat_world();
    let players = paths.players_dir();
    let dat = player_file(&paths, &format!("{DIFFJOIN}.dat"));
    fs::remove_file(&dat).unwrap();
    fs::create_dir(&dat).unwrap();
    let before = snapshot(&players);
    let result = load_player(&paths, &offline("DiffJoin"), now());
    assert!(
        matches!(result, PlayerLoadResult::Unavailable { .. }),
        "{result:?}"
    );
    assert_eq!(snapshot(&players), before);

    // The same for `.dat_old` when `.dat` is missing.
    let (_temp, paths) = flat_world();
    let players = paths.players_dir();
    fs::remove_file(player_file(&paths, &format!("{DIFFJOIN}.dat"))).unwrap();
    let dat_old = player_file(&paths, &format!("{DIFFJOIN}.dat_old"));
    fs::remove_file(&dat_old).unwrap();
    fs::create_dir(&dat_old).unwrap();
    let before = snapshot(&players);
    let result = load_player(&paths, &offline("DiffJoin"), now());
    assert!(
        matches!(result, PlayerLoadResult::Unavailable { .. }),
        "{result:?}"
    );
    assert_eq!(snapshot(&players), before);
}

#[test]
fn a_damaged_file_that_cannot_be_backed_up_is_unavailable() {
    // Without a backup, the next two saves would rotate the damaged bytes away, so the join is
    // refused instead and nothing else is read. A folder at the backup's name makes the copy
    // fail on every system.
    let (_temp, paths) = flat_world();
    let players = paths.players_dir();
    fs::write(
        player_file(&paths, &format!("{DIFFJOIN}.dat")),
        b"broken current",
    )
    .unwrap();
    fs::create_dir(player_file(&paths, &format!("{DIFFJOIN}{STAMP}.dat"))).unwrap();
    let before = snapshot(&players);
    let result = load_player(&paths, &offline("DiffJoin"), now());
    assert!(
        matches!(result, PlayerLoadResult::Unavailable { .. }),
        "{result:?}"
    );
    assert_eq!(snapshot(&players), before);
}

#[test]
fn an_unreadable_dat_is_never_saved_over() {
    let (_temp, paths) = flat_world();
    let players = paths.players_dir();
    let dat = player_file(&paths, &format!("{DIFFJOIN}.dat"));
    let data = loaded(load_player(&paths, &offline("DiffJoin"), now()));
    fs::remove_file(&dat).unwrap();
    fs::create_dir(&dat).unwrap();
    let before = snapshot(&players);
    let error = save_player(
        &paths,
        uuid(DIFFJOIN),
        &save_of(&data, "DiffJoin", creative_fields()),
        1,
    )
    .unwrap_err();
    assert!(matches!(error, NbtFileError::Io { .. }), "{error:?}");
    assert!(!error.is_corrupt());
    assert_eq!(error.path(), dat);
    assert_eq!(snapshot(&players), before);
}

#[test]
fn a_player_with_a_too_long_string_is_saved_without_that_string() {
    let (_temp, paths) = flat_world();
    let mut data = loaded(load_player(&paths, &offline("DiffJoin"), now()));
    // One byte over the limit, in 3-byte characters.
    let long = format!("{}x", "\u{20AC}".repeat(21_845));
    let mut raw = data.raw.as_ref().clone();
    raw.insert("PluginNote", long);
    raw.insert("PluginNumber", 5i32);
    data.raw = raw.into();
    let save = save_of(&data, "DiffJoin", creative_fields());
    save_player(&paths, uuid(DIFFJOIN), &save, 1).unwrap();

    let stored = read_player(&player_file(&paths, &format!("{DIFFJOIN}.dat")));
    assert_eq!(stored.string("PluginNote"), Some(""));
    assert_eq!(stored.int("PluginNumber"), Some(5));
}

#[test]
fn a_4903_file_is_refused_and_left_alone() {
    let (_temp, paths) = flat_world();
    let players = paths.players_dir();
    let dat = player_file(&paths, &format!("{DIFFJOIN}.dat"));
    write_player(&dat, &with_data_version(read_player(&dat), 4903));
    let before = snapshot(&players);
    // `.dat_old` is valid, but the gate applies to the first file that parsed.
    assert_eq!(
        load_player(&paths, &offline("DiffJoin"), now()),
        PlayerLoadResult::Refused {
            data_version: Some(4903),
            side_files: SideFiles::default(),
        }
    );
    assert_eq!(snapshot(&players), before);

    // A missing DataVersion and a newer one are refused too.
    let mut doc = read_player(&dat);
    doc.remove("DataVersion");
    write_player(&dat, &doc);
    assert_eq!(
        load_player(&paths, &offline("DiffJoin"), now()),
        PlayerLoadResult::Refused {
            data_version: None,
            side_files: SideFiles::default(),
        }
    );
    write_player(&dat, &with_data_version(doc, 5024));
    assert_eq!(
        load_player(&paths, &offline("DiffJoin"), now()),
        PlayerLoadResult::Refused {
            data_version: Some(5024),
            side_files: SideFiles::default(),
        }
    );
}

#[test]
fn a_player_without_files_is_not_found_and_nothing_is_created() {
    let (_temp, paths) = flat_world();
    let before = snapshot(paths.root());
    assert_eq!(
        load_player(&paths, &offline("Stranger"), now()),
        PlayerLoadResult::NotFound {
            side_files: SideFiles::default(),
        }
    );
    assert_eq!(snapshot(paths.root()), before);

    let temp = tempfile::tempdir().unwrap();
    let empty = WorldPaths::new(temp.path());
    assert_eq!(
        load_player(&empty, &offline("Stranger"), now()),
        PlayerLoadResult::NotFound {
            side_files: SideFiles::default(),
        }
    );
    assert!(names(temp.path()).is_empty());
}

#[test]
fn online_mode_adopts_the_offline_file_only_after_parse_and_gate() {
    let online = |name: &str| PlayerLoadRequest {
        uuid: Uuid::from_u128(0x6a1c_0bf0_59c1_4d0f_9a2b_3c4d_5e6f_7081),
        name: name.to_owned(),
        online_mode: true,
    };
    let dat = format!("{DIFFJOIN}.dat");
    let dat_old = format!("{DIFFJOIN}.dat_old");

    // Accepted: the offline `.dat` is read and renamed to `.dat.offline-read`.
    let (_temp, paths) = flat_world();
    let original = read_player(&player_file(&paths, &dat));
    let data = loaded(load_player(&paths, &online("DiffJoin"), now()));
    assert_eq!(*data.raw, original);
    assert!(!player_file(&paths, &dat).exists());
    assert_eq!(
        read_player(&player_file(&paths, &format!("{dat}.offline-read"))),
        original
    );
    assert!(player_file(&paths, &dat_old).is_file());

    // Refused: nothing is renamed.
    let (_temp, paths) = flat_world();
    let file = player_file(&paths, &dat);
    write_player(&file, &with_data_version(read_player(&file), 4903));
    let before = snapshot(&paths.players_dir());
    assert_eq!(
        load_player(&paths, &online("DiffJoin"), now()),
        PlayerLoadResult::Refused {
            data_version: Some(4903),
            side_files: SideFiles::default(),
        }
    );
    assert_eq!(snapshot(&paths.players_dir()), before);

    // Damaged: backed up under its own name and not renamed; the offline `.dat_old` is then
    // adopted instead.
    let (_temp, paths) = flat_world();
    fs::write(player_file(&paths, &dat), b"broken").unwrap();
    let old = read_player(&player_file(&paths, &dat_old));
    let data = loaded(load_player(&paths, &online("DiffJoin"), now()));
    assert_eq!(*data.raw, old);
    assert_eq!(fs::read(player_file(&paths, &dat)).unwrap(), b"broken");
    assert!(player_file(&paths, &format!("{DIFFJOIN}{STAMP}.dat")).is_file());
    assert!(!player_file(&paths, &dat_old).exists());
    assert!(player_file(&paths, &format!("{dat_old}.offline-read")).is_file());

    // The player's own file wins; the offline file is not touched.
    let (_temp, paths) = flat_world();
    let request = online("DiffJoin");
    let own = player_file(&paths, &format!("{}.dat", request.uuid));
    write_player(&own, &Compound::new().with("DataVersion", 5023i32));
    let before = snapshot(&paths.players_dir());
    let data = loaded(load_player(&paths, &request, now()));
    assert_eq!(data.raw.len(), 1);
    assert_eq!(snapshot(&paths.players_dir()), before);

    // Offline mode never falls back.
    let (_temp, paths) = flat_world();
    let mut request = online("DiffJoin");
    request.online_mode = false;
    let before = snapshot(&paths.players_dir());
    assert_eq!(
        load_player(&paths, &request, now()),
        PlayerLoadResult::NotFound {
            side_files: SideFiles::default(),
        }
    );
    assert_eq!(snapshot(&paths.players_dir()), before);
}

/// A player file nobody saved since the 26.4 to 26.4.1 move keeps 5136 and is read in the 26.4
/// mode; a 26.3 one is refused and left as it is.
#[test]
fn a_5136_player_file_is_read_in_26_4_mode() {
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let temp = tempfile::tempdir().unwrap();
        let paths = WorldPaths::new(temp.path());
        fs::create_dir_all(paths.players_dir()).unwrap();
        let request = offline("Lazy");
        let file = paths.players_dir().join(format!("{}.dat", request.uuid));
        let item = Compound::new()
            .with("Slot", 0i8)
            .with("id", "minecraft:diamond")
            .with("count", 3i32);
        write_player(
            &file,
            &Compound::new()
                .with("DataVersion", 5136i32)
                .with("Pos", doubles([7.5, -60.0, -6.5]))
                .with("Inventory", Tag::List(vec![Tag::Compound(item.clone())])),
        );
        let data = loaded(load_player(&paths, &request, now()));
        assert_eq!(data.raw.get("Pos"), Some(&doubles([7.5, -60.0, -6.5])));
        assert_eq!(
            data.raw.get("Inventory"),
            Some(&Tag::List(vec![Tag::Compound(item)]))
        );
        assert_eq!(data.stored.pos, Some([7.5, -60.0, -6.5]));

        write_player(&file, &Compound::new().with("DataVersion", 5023i32));
        let before = fs::read(&file).unwrap();
        assert!(matches!(
            load_player(&paths, &request, now()),
            PlayerLoadResult::Refused {
                data_version: Some(5023),
                ..
            }
        ));
        assert_eq!(fs::read(&file).unwrap(), before);
    });
}

#[test]
fn vectors_are_read_leniently() {
    let temp = tempfile::tempdir().unwrap();
    let paths = WorldPaths::new(temp.path());
    fs::create_dir_all(paths.players_dir()).unwrap();
    let request = offline("Lenient");
    let file = paths.players_dir().join(format!("{}.dat", request.uuid));
    let load = |pos: Tag, rotation: Tag| {
        write_player(
            &file,
            &Compound::new()
                .with("DataVersion", 5023i32)
                .with("Pos", pos)
                .with("Rotation", rotation),
        );
        loaded(load_player(&paths, &request, now())).stored
    };

    let floats = load(
        Tag::List(vec![Tag::Float(7.5), Tag::Float(-60.0), Tag::Float(-6.5)]),
        Tag::List(vec![Tag::Double(90.0), Tag::Double(-15.0)]),
    );
    assert_eq!(floats.pos, Some([7.5, -60.0, -6.5]));
    assert_eq!(floats.rotation, Some([90.0, -15.0]));

    let ints = load(Tag::IntArray(vec![7, -60, -6]), Tag::IntArray(vec![180, 0]));
    assert_eq!(ints.pos, Some([7.0, -60.0, -6.0]));
    assert_eq!(ints.rotation, Some([180.0, 0.0]));

    let wrong_counts = load(
        Tag::List(vec![Tag::Double(1.0), Tag::Double(2.0)]),
        Tag::List(vec![Tag::Float(1.0), Tag::Float(2.0), Tag::Float(3.0)]),
    );
    assert_eq!(wrong_counts.pos, None);
    assert_eq!(wrong_counts.rotation, None);

    let not_numbers = load(
        Tag::List(vec![Tag::from("1"), Tag::from("2"), Tag::from("3")]),
        Tag::from("0,0"),
    );
    assert_eq!(not_numbers.pos, None);
    assert_eq!(not_numbers.rotation, None);
}

#[test]
fn a_root_vehicle_keeps_its_own_position_wherever_the_player_is_saved() {
    let (_temp, paths) = flat_world();
    let data = loaded(load_player(&paths, &offline("DiffJoin"), now()));
    let vehicle = Compound::new()
        .with("Attach", Tag::IntArray(vec![5, 6, 7, 8]))
        .with(
            "Entity",
            Compound::new()
                .with("id", "minecraft:boat")
                .with("Pos", doubles([7.5, -60.0, -6.5]))
                .with("UUID", Tag::IntArray(vec![5, 6, 7, 8]))
                .with("Passengers", Tag::List(vec![])),
        );
    let mut raw = (*data.raw).clone();
    raw.insert("RootVehicle", vehicle.clone());
    let riding = PlayerData {
        stored: extract_stored(&raw),
        raw: Arc::new(raw),
    };

    // Saved where it was loaded: the vehicle is untouched.
    let mut fields = creative_fields();
    fields.pos = [7.5, -60.0, -6.5];
    let merged = merge_player(
        &save_of(&riding, "DiffJoin", fields.clone()),
        uuid(DIFFJOIN),
        1,
    );
    assert_eq!(merged.compound("RootVehicle"), Some(&vehicle));

    // Saved elsewhere (the seat): the vehicle still stays where it is.
    fields.pos = [20.5, -59.0, 3.5];
    let merged = merge_player(&save_of(&riding, "DiffJoin", fields), uuid(DIFFJOIN), 1);
    assert_eq!(merged.compound("RootVehicle"), Some(&vehicle));
    assert_non_owned_kept(&riding.raw, &merged);
}

#[test]
fn a_nested_root_vehicle_round_trips_through_merge() {
    let (_temp, paths) = flat_world();
    let data = loaded(load_player(&paths, &offline("DiffJoin"), now()));
    // A boat carrying a horse that carries a chest minecart: `Attach` is the horse, the
    // directly ridden entity, while `Entity` is the whole root stack.
    let cart = Compound::new()
        .with("id", "minecraft:chest_minecart")
        .with("Items", Tag::List(Vec::new()));
    let horse = Compound::new()
        .with("id", "minecraft:horse")
        .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]))
        .with("Passengers", Tag::List(vec![Tag::Compound(cart)]));
    let root = Compound::new()
        .with("id", "minecraft:oak_boat")
        .with("UUID", Tag::IntArray(vec![9, 10, 11, 12]))
        .with("Pos", doubles([7.5, -60.0, -6.5]))
        .with("Passengers", Tag::List(vec![Tag::Compound(horse)]));
    let vehicle = Compound::new()
        .with("Attach", Tag::IntArray(vec![1, 2, 3, 4]))
        .with("Entity", root);
    let mut raw = (*data.raw).clone();
    raw.insert("RootVehicle", vehicle.clone());
    let riding = PlayerData {
        stored: extract_stored(&raw),
        raw: Arc::new(raw),
    };

    // Saved where it was loaded: the whole stack is untouched, nested riders included.
    let mut fields = creative_fields();
    fields.pos = [7.5, -60.0, -6.5];
    let merged = merge_player(
        &save_of(&riding, "DiffJoin", fields.clone()),
        uuid(DIFFJOIN),
        1,
    );
    assert_eq!(merged.compound("RootVehicle"), Some(&vehicle));

    // Saved elsewhere: the root, `Attach` and the nested stack stay as they are.
    fields.pos = [20.5, -59.0, 3.5];
    let merged = merge_player(&save_of(&riding, "DiffJoin", fields), uuid(DIFFJOIN), 1);
    assert_eq!(merged.compound("RootVehicle"), Some(&vehicle));
}
