//! A player's saved document, built from a [`PlayerSave`]. The player file and the commands
//! that read a player's data (`data get`, `nbt=`, predicates) both come from here, so there
//! is one list of keys.

use plank_nbt::{Compound, Tag};
use uuid::Uuid;

use crate::{PlayerSave, StoredAbilities};

const INVENTORY: &str = "Inventory";
const ENDER_ITEMS: &str = "EnderItems";
const EQUIPMENT: &str = "equipment";
const RECIPE_BOOK: &str = "recipeBook";

/// The one writer of a player's document: what a save stores (R64) and what the commands read
/// of a live player. It is the loaded document (`save.raw`, or an empty one for a new player)
/// with the keys Plank owns rewritten and every other key kept, in place.
///
/// Owned keys:
///
/// * `Pos`, `Rotation`, `Motion` and `fall_distance` as given (vanilla stores the current
///   delta movement and fall distance), `OnGround`, `Dimension` (the level's name), `UUID`,
///   `DataVersion`
///   (5023), `SelectedItemSlot`, `playerGameType` and `previousPlayerGameType` (removed when
///   `None`, as vanilla's `storeNullable` does, so a stale value cannot linger);
/// * the 7 `abilities` keys, as the application derived them from the game mode (other keys in
///   that compound are kept);
/// * `WorldUUIDMost`/`WorldUUIDLeast`, removed when the world UUID is unknown: Paper prefers
///   them over `Dimension`, so stale values would send the player to another world;
/// * `bukkit.lastKnownName`, `bukkit.lastPlayed` (`now_ms`), `bukkit.firstPlayed` (the login
///   time, only if absent), `Paper.LastLogin` (the login time) and `Paper.LastSeen` (`now_ms`),
///   as Paper's `CraftPlayer` writes them;
/// * `Health 20f` and `DeathTime 0s` when the player was reset to full health (D12);
/// * only when `fields.items` is `Some` (M7 D19): `Inventory` and `EnderItems` (written even
///   when empty, as vanilla does) and `equipment` (when absent or empty, removed unless the
///   selected slot holds a stack, which makes vanilla write it empty; as vanilla
///   omits it). With `None` the three loaded keys are kept unchanged;
/// * only when `fields.recipe_book` is `Some`: `recipeBook`.
///
/// Keys that already exist keep their position; new keys are appended in vanilla's save order.
/// The loaded document is deep-cloned, which recurses once per nesting level: call this on a
/// thread with a large stack (the storage workers have 8 MiB).
pub fn player_document(save: &PlayerSave, uuid: Uuid, now_ms: i64, data_version: i32) -> Compound {
    let fields = &save.fields;
    let mut doc = save.raw.as_deref().cloned().unwrap_or_default();
    doc.insert("Pos", doubles(fields.pos));
    doc.insert("Motion", doubles(fields.motion));
    doc.insert(
        "Rotation",
        Tag::List(fields.rotation.iter().map(|&v| Tag::Float(v)).collect()),
    );
    doc.insert("fall_distance", fields.fall_distance);
    doc.insert("OnGround", fields.on_ground);
    doc.insert("UUID", uuid_ints(uuid));
    if let Some(world) = save.world_uuid {
        let (most, least) = world.as_u64_pair();
        doc.insert("WorldUUIDMost", most.cast_signed());
        doc.insert("WorldUUIDLeast", least.cast_signed());
    } else {
        doc.remove("WorldUUIDMost");
        doc.remove("WorldUUIDLeast");
    }
    if fields.health_reset {
        doc.insert("Health", 20.0f32);
        doc.insert("DeathTime", 0i16);
    }
    if let Some(items) = &fields.items {
        match &items.equipment {
            Some(equipment) if !equipment.is_empty() => {
                doc.insert(EQUIPMENT, equipment.clone());
            }
            // `PlayerEquipment.isEmpty` also looks at the held stack: with one, the official
            // save writes the compound although no slot of its own is filled.
            _ if holds_a_stack(&items.inventory, fields.selected_slot) => {
                doc.insert(EQUIPMENT, Compound::new());
            }
            _ => {
                doc.remove(EQUIPMENT);
            }
        }
    }
    doc.insert("DataVersion", data_version);
    if let Some(items) = &fields.items {
        doc.insert(INVENTORY, compound_list(&items.inventory));
    }
    doc.insert("SelectedItemSlot", fields.selected_slot);
    write_abilities(doc.compound_entry("abilities"), &fields.abilities);
    if let Some(items) = &fields.items {
        doc.insert(ENDER_ITEMS, compound_list(&items.ender_items));
    }
    doc.insert("playerGameType", fields.game_type);
    if let Some(previous) = fields.previous_game_type {
        doc.insert("previousPlayerGameType", previous);
    } else {
        doc.remove("previousPlayerGameType");
    }
    if let Some(recipe_book) = &fields.recipe_book {
        doc.insert(RECIPE_BOOK, recipe_book.clone());
    }
    doc.insert(
        "Dimension",
        fields.dimension.name().unwrap_or("minecraft:overworld"),
    );

    let bukkit = doc.compound_entry("bukkit");
    bukkit.insert("lastKnownName", save.name.as_str());
    bukkit.insert("lastPlayed", now_ms);
    if !bukkit.contains_key("firstPlayed") {
        bukkit.insert("firstPlayed", save.login_ms);
    }
    let paper = doc.compound_entry("Paper");
    paper.insert("LastLogin", save.login_ms);
    paper.insert("LastSeen", now_ms);
    doc
}

/// Whether `inventory` (`ItemStackWithSlot` entries) holds a stack in the selected slot.
fn holds_a_stack(inventory: &[Compound], selected: i32) -> bool {
    inventory
        .iter()
        .any(|entry| entry.int("Slot") == Some(selected))
}

/// A list tag of compounds.
fn compound_list(entries: &[Compound]) -> Tag {
    Tag::List(entries.iter().cloned().map(Tag::Compound).collect())
}

/// The 7 keys of vanilla's `Abilities.Packed` codec, in its order.
fn write_abilities(target: &mut Compound, abilities: &StoredAbilities) {
    target.insert("invulnerable", abilities.invulnerable);
    target.insert("flying", abilities.flying);
    target.insert("mayfly", abilities.may_fly);
    target.insert("instabuild", abilities.instabuild);
    target.insert("mayBuild", abilities.may_build);
    target.insert("flySpeed", abilities.fly_speed);
    target.insert("walkSpeed", abilities.walk_speed);
}

/// A `List<Double>` (vanilla's `Vec3` codec).
fn doubles(values: [f64; 3]) -> Tag {
    Tag::List(values.iter().map(|&v| Tag::Double(v)).collect())
}

/// A UUID as vanilla's `UUIDUtil.CODEC` stores it: four big-endian ints, most significant
/// first.
fn uuid_ints(uuid: Uuid) -> Vec<i32> {
    let (words, _) = uuid.as_bytes().as_chunks::<4>();
    words.iter().map(|&word| i32::from_be_bytes(word)).collect()
}
