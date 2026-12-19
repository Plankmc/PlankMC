//! Player files: `players/data/<uuid>.dat` and its previous copy `<uuid>.dat_old` (R60-R65,
//! D12).
//!
//! * **Loading** ([`load_player`]) follows vanilla's `PlayerDataStorage.load`: `.dat` first,
//!   then `.dat_old`, with Paper's online-mode fallback to the offline-UUID file. Unlike
//!   vanilla, an I/O error is never mistaken for a missing or damaged file: the result is
//!   [`PlayerLoadResult::Unavailable`] and nothing is backed up or written, because the file may
//!   be perfectly fine once the error clears.
//! * **Damaged files are kept.** A file whose gzip or NBT content is damaged is copied to
//!   `<uuid>_corrupted_<date><suffix>` before anything else happens, since the next save rotates
//!   `.dat` into `.dat_old` and the one after that deletes it.
//! * **The gate** ([`gate`]) runs on the first file that parses. A refused file
//!   makes the player join as read-only, so the file is never overwritten that session.
//! * **Extraction** ([`extract_stored`]) reads the values the application needs with the same
//!   leniency as vanilla's codecs; sanitising them is the application's job (R62, R63).
//! * **Saving** ([`save_player`]) rewrites only the keys Plank owns ([`merge_player`], R64) on
//!   top of the document that was loaded, so inventories, effects, statistics kept by Paper and
//!   anything else Plank does not simulate survive a session on Plank unchanged. The file is
//!   replaced with vanilla's `.dat_old` rotation (R65).
//!
//! Advancement and statistics JSON files (`players/advancements`, `players/stats`) are never
//! touched.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use plank_nbt::{Compound, Tag};
use plank_ports::{
    PlayerData, PlayerLoadRequest, PlayerLoadResult, PlayerSave, SideFiles, StoredAbilities,
    StoredPlayer,
};
use plank_types::{Identifier, offline_uuid};
use tracing::{error, warn};
use uuid::Uuid;

use crate::error::NbtFileError;
use crate::gate::{self, DataKind, Gate};
use crate::layout::WorldPaths;
use crate::nbt_file;

/// The suffix of a player's current file.
const DAT: &str = ".dat";

/// The suffix of the copy the previous save left (vanilla `Util.safeReplaceFile`'s backup).
const DAT_OLD: &str = ".dat_old";

/// Appended to an offline-UUID file once an online-mode server has adopted it (Spigot), so it
/// is never read again for another player with the same name.
const OFFLINE_READ: &str = ".offline-read";

/// The dimension written for a level that names no vanilla level.
const OVERWORLD: &str = "minecraft:overworld";

/// The player's main inventory (`ItemStackWithSlot` list).
const INVENTORY: &str = "Inventory";

/// The player's ender chest (`ItemStackWithSlot` list).
const ENDER_ITEMS: &str = "EnderItems";

/// Armour, off-hand, body and saddle (`EntityEquipment` compound).
const EQUIPMENT: &str = "equipment";

/// The recipe book (`ServerRecipeBook` compound).
const RECIPE_BOOK: &str = "recipeBook";

/// A riding player's saved vehicle stack (written only while riding).
const ROOT_VEHICLE: &str = "RootVehicle";

/// Loads, gates and extracts a player's data (R60, R61); `now` names corruption backups.
///
/// 1. For each suffix, `.dat` then `.dat_old`, the candidate is `<uuid><suffix>`; in online
///    mode, when that file does not exist, `<offline uuid of the name><suffix>` (Paper's
///    fallback for a server switched from offline to online mode).
/// 2. A missing candidate moves on to the next suffix. A candidate that cannot be read for
///    any other I/O reason ends the load with `Unavailable`: nothing else is read, backed up
///    or renamed. A damaged one (gzip or NBT) is copied aside and the next suffix is tried; if
///    the copy cannot be made, the load is `Unavailable` too, so a later save can never rotate
///    away the only copy of the damaged bytes.
/// 3. The first candidate that parses is gated: `Refused` if its `DataVersion` is not 26.3,
///    otherwise `Loaded`. Only an accepted offline-UUID file is renamed to
///    `<file>.offline-read`, so a refused or damaged one stays where it was.
/// 4. When nothing parses: `NotFound` if both candidates are missing, otherwise `Corrupt`.
/// 5. Every outcome but `Unavailable` also carries the statistics and advancements files,
///    read on their own, so they survive a missing or damaged `.dat`.
///
/// Every outcome other than `Loaded` and `NotFound` is logged here, with the file, so the
/// application does not log it again.
pub fn load_player(
    paths: &WorldPaths,
    request: &PlayerLoadRequest,
    now: SystemTime,
) -> PlayerLoadResult {
    let dir = paths.players_dir();
    let mut damaged = Vec::new();
    for suffix in [DAT, DAT_OLD] {
        let (file, content) = read_candidate(&dir, request, suffix);
        match content {
            Ok(None) => {}
            Ok(Some(root)) => {
                return with_side_files(accept(root, &file, request), paths, request);
            }
            Err(error) if error.is_corrupt() => {
                if let Err(unavailable) = back_up(&file, &error, request, now) {
                    return unavailable;
                }
                damaged.push(error.to_string());
            }
            Err(error) => return unavailable(request, &error),
        }
    }
    if damaged.is_empty() {
        with_side_files(
            PlayerLoadResult::NotFound {
                side_files: SideFiles::default(),
            },
            paths,
            request,
        )
    } else {
        with_side_files(
            PlayerLoadResult::Corrupt {
                error: damaged.join("; "),
                side_files: SideFiles::default(),
            },
            paths,
            request,
        )
    }
}

/// The raw values the application uses from a player document (R62's input).
///
/// Every value is read the way vanilla's codecs read it, so a file that loads in vanilla or
/// Paper gives the same values here, and nothing is clamped or validated:
///
/// * `Pos`, `Rotation` and `Motion` accept any numeric collection (a list of any numeric
///   type, a byte, int or long array) with exactly 3, 2 and 3 elements, converted like Java's
///   `Number.doubleValue()` / `floatValue()`; anything else is absent.
/// * `Dimension` and the dimension of `LastDeathLocation` are identifiers in their canonical
///   `namespace:path` form (`overworld` is `minecraft:overworld`); an invalid one is absent, as
///   vanilla's identifier codec rejects it.
/// * `playerGameType` and `previousPlayerGameType` are any numeric value (Java
///   `Number.intValue()`), unmapped: the application applies `GameType.byId`.
/// * `abilities` follows vanilla's `Abilities.Packed` codec: missing keys take vanilla's
///   defaults, and a key of the wrong type makes the whole compound fall back to the defaults.
/// * `WorldUUIDMost` and `WorldUUIDLeast` (Paper) give the world UUID only when both are
///   numeric.
/// * `Inventory`, `EnderItems`, `equipment` and `recipeBook` are copied raw (M7 D19): the
///   application decodes items with its own codecs. List elements that are not compounds are
///   skipped, as vanilla's list codec drops them.
pub fn extract_stored(raw: &Compound) -> StoredPlayer {
    StoredPlayer {
        pos: exactly(raw.numbers("Pos")),
        rotation: exactly(raw.get("Rotation").and_then(boxed_floats)),
        motion: exactly(raw.numbers("Motion")),
        on_ground: raw.boolean("OnGround").unwrap_or(false),
        dimension: raw.string("Dimension").and_then(canonical_identifier),
        world_uuid: world_uuid(raw),
        game_type: raw.get("playerGameType").and_then(boxed_int),
        previous_game_type: raw.get("previousPlayerGameType").and_then(boxed_int),
        abilities: abilities(raw.get("abilities")),
        selected_slot: raw.int("SelectedItemSlot").unwrap_or(0),
        health: raw.float("Health"),
        last_death_location: last_death_location(raw),
        portal_cooldown: raw.int("PortalCooldown").unwrap_or(0),
        inventory: compounds(raw, INVENTORY),
        ender_items: compounds(raw, ENDER_ITEMS),
        equipment: raw.compound(EQUIPMENT).cloned(),
        recipe_book: raw.compound(RECIPE_BOOK).cloned(),
        time_since_rest: None,
        stats_json: None,
        advancements_json: None,
    }
}

/// The document to store for a save (R64): the loaded document (`save.raw`, or an empty one
/// for a new player) with the keys Plank owns rewritten and every other key kept, in place.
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
/// * `RootVehicle.Entity.Pos`, set to the saved position when it differs from the loaded one.
///   Paper respawns the vehicle from its stored position and remounts the player, which would
///   otherwise teleport the player back to where the vehicle was left;
/// * only when `fields.items` is `Some` (M7 D19): `Inventory` and `EnderItems` (written even
///   when empty, as vanilla does) and `equipment` (removed when absent or empty, as vanilla
///   omits it). With `None` the three loaded keys are kept unchanged;
/// * only when `fields.recipe_book` is `Some`: `recipeBook`.
///
/// Keys that already exist keep their position; new keys are appended in vanilla's save order.
/// The loaded document is deep-cloned, which recurses once per nesting level: call this on a
/// thread with a large stack (the storage workers have 8 MiB).
pub fn merge_player(save: &PlayerSave, uuid: Uuid, now_ms: i64) -> Compound {
    let fields = &save.fields;
    let mut doc = save.raw.as_deref().cloned().unwrap_or_default();
    let loaded_pos: Option<[f64; 3]> = exactly(doc.numbers("Pos"));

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
            _ => {
                doc.remove(EQUIPMENT);
            }
        }
    }
    doc.insert("DataVersion", gate::current_data_version());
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
    doc.insert("Dimension", fields.dimension.name().unwrap_or(OVERWORLD));

    let bukkit = doc.compound_entry("bukkit");
    bukkit.insert("lastKnownName", save.name.as_str());
    bukkit.insert("lastPlayed", now_ms);
    if !bukkit.contains_key("firstPlayed") {
        bukkit.insert("firstPlayed", save.login_ms);
    }
    let paper = doc.compound_entry("Paper");
    paper.insert("LastLogin", save.login_ms);
    paper.insert("LastSeen", now_ms);

    if !loaded_pos.is_some_and(|loaded| same_position(loaded, fields.pos)) {
        move_root_vehicle(&mut doc, fields.pos);
    }
    doc
}

/// Writes a player's file with vanilla's rotation (R65): the merged document ([`merge_player`])
/// goes to a synced temporary `<uuid>-<random>.dat`, the current `.dat` becomes `.dat_old`
/// (replacing it), and the temporary file becomes `.dat`; each rename is retried and a failed
/// final rename restores `.dat` from `.dat_old`. A crash at any point leaves a complete copy
/// that [`load_player`] finds.
///
/// Errors are returned, not logged: the caller reports them once.
pub fn save_player(
    paths: &WorldPaths,
    uuid: Uuid,
    save: &PlayerSave,
    now_ms: i64,
) -> Result<(), NbtFileError> {
    let dir = paths.players_dir();
    let target = dir.join(format!("{uuid}{DAT}"));
    let backup = dir.join(format!("{uuid}{DAT_OLD}"));
    let bytes = match nbt_file::encode_gzip_nbt(&merge_player(save, uuid, now_ms)) {
        Ok(bytes) => bytes,
        Err(source) => {
            return Err(NbtFileError::Encode {
                path: target,
                source,
            });
        }
    };
    nbt_file::safe_replace(&target, &bytes, &backup, &format!("{uuid}-")).map_err(|source| {
        NbtFileError::Io {
            path: target,
            source,
        }
    })?;
    for (path, text) in [
        (paths.stats_file(&uuid), save.fields.stats_json.as_deref()),
        (
            paths.advancements_file(&uuid),
            save.fields.advancements_json.as_deref(),
        ),
    ] {
        let Some(text) = text else {
            continue;
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| NbtFileError::Io {
                path: path.clone(),
                source,
            })?;
        }
        std::fs::write(&path, text).map_err(|source| NbtFileError::Io { path, source })?;
    }
    Ok(())
}

/// A player file that may be read.
#[derive(Debug)]
struct PlayerFile {
    path: PathBuf,
    /// The UUID in the file name: the stem of its corruption backup.
    stem: String,
    suffix: &'static str,
    /// Whether this is the offline-UUID file of an online-mode player (Paper's fallback).
    offline: bool,
}

/// Reads the candidate for `suffix` (step 1 of [`load_player`]). The offline-UUID file is
/// consulted only in online mode and only when the player's own file does not exist; any
/// other outcome of reading the own file (even an error) settles the candidate.
fn read_candidate(
    dir: &Path,
    request: &PlayerLoadRequest,
    suffix: &'static str,
) -> (PlayerFile, Result<Option<Compound>, NbtFileError>) {
    let own = PlayerFile {
        path: dir.join(format!("{}{suffix}", request.uuid)),
        stem: request.uuid.to_string(),
        suffix,
        offline: false,
    };
    let content = nbt_file::read_gzip_nbt(&own.path);
    if !request.online_mode || !matches!(content, Ok(None)) {
        return (own, content);
    }
    let offline = offline_uuid(&request.name);
    if offline == request.uuid {
        return (own, content);
    }
    let file = PlayerFile {
        path: dir.join(format!("{offline}{suffix}")),
        stem: offline.to_string(),
        suffix,
        offline: true,
    };
    let content = nbt_file::read_gzip_nbt(&file.path);
    if !matches!(content, Ok(None)) {
        warn!(
            "Using offline mode UUID file for player {} as it is the only copy we can find.",
            request.name
        );
    }
    (file, content)
}

/// Gates the first document that parsed (steps 3 and 4 of R60).
/// Reads the player's statistics and advancements files on their own (vanilla's
/// `PlayerList.getPlayerStats` / `getPlayerAdvancements`): every outcome but `Unavailable`
/// carries them, whatever happened to the `.dat`, so a missing or damaged `.dat` cannot
/// wipe them at the next save. The rest statistic Plank reads from the statistics file
/// (M11c1 PH) travels with them.
fn with_side_files(
    result: PlayerLoadResult,
    paths: &WorldPaths,
    request: &PlayerLoadRequest,
) -> PlayerLoadResult {
    let side_files = read_side_files(paths, &request.uuid);
    match result {
        PlayerLoadResult::Loaded(mut data) => {
            data.stored.time_since_rest = side_files.time_since_rest;
            data.stored.stats_json = side_files.stats_json;
            data.stored.advancements_json = side_files.advancements_json;
            PlayerLoadResult::Loaded(data)
        }
        PlayerLoadResult::NotFound { .. } => PlayerLoadResult::NotFound { side_files },
        PlayerLoadResult::Corrupt { error, .. } => PlayerLoadResult::Corrupt { error, side_files },
        PlayerLoadResult::Refused { data_version, .. } => PlayerLoadResult::Refused {
            data_version,
            side_files,
        },
        PlayerLoadResult::Unavailable { error } => PlayerLoadResult::Unavailable { error },
    }
}

/// The player's two side files (`players/stats`, `players/advancements`), each absent when
/// it does not exist or cannot be read.
fn read_side_files(paths: &WorldPaths, uuid: &Uuid) -> SideFiles {
    let stats_json = std::fs::read_to_string(paths.stats_file(uuid)).ok();
    SideFiles {
        time_since_rest: stats_json
            .as_deref()
            .and_then(crate::stats::parse_time_since_rest),
        stats_json,
        advancements_json: std::fs::read_to_string(paths.advancements_file(uuid)).ok(),
    }
}

fn accept(root: Compound, file: &PlayerFile, request: &PlayerLoadRequest) -> PlayerLoadResult {
    match gate::gate(DataKind::Player, gate::data_version(&root)) {
        Gate::Refuse { found } => {
            warn!(
                "Player data of {} ({}) in {} has DataVersion {}; it is ignored this session and \
                 will not be overwritten. Log in once on Paper 26.3 to upgrade it",
                request.name,
                request.uuid,
                file.path.display(),
                found.map_or_else(|| "none".to_owned(), |v| v.to_string())
            );
            PlayerLoadResult::Refused {
                data_version: found,
                side_files: SideFiles::default(),
            }
        }
        Gate::Accept => {
            if file.offline {
                mark_offline_read(&file.path);
            }
            let stored = extract_stored(&root);
            PlayerLoadResult::Loaded(Box::new(PlayerData {
                stored,
                raw: Arc::new(root),
            }))
        }
    }
}

/// Copies a damaged file aside (vanilla `PlayerDataStorage.backup`). `Err` carries the
/// `Unavailable` result when the copy fails.
fn back_up(
    file: &PlayerFile,
    damage: &NbtFileError,
    request: &PlayerLoadRequest,
    now: SystemTime,
) -> Result<(), PlayerLoadResult> {
    match nbt_file::backup_corrupted(&file.path, &file.stem, file.suffix, now) {
        Ok(backup) => {
            warn!(
                "Failed to load player data for {}: {damage}; backed up as {}",
                request.uuid,
                backup.display()
            );
            Ok(())
        }
        Err(e) => {
            error!(
                "Failed to back up the damaged player data of {} ({}) in {}: {e} (the file is \
                 damaged: {damage}); the player was disconnected and nothing was written",
                request.name,
                request.uuid,
                file.path.display()
            );
            Err(PlayerLoadResult::Unavailable {
                error: format!(
                    "{} is damaged and could not be backed up: {e}",
                    file.path.display()
                ),
            })
        }
    }
}

/// The result for a file that exists but cannot be read (R61).
fn unavailable(request: &PlayerLoadRequest, error: &NbtFileError) -> PlayerLoadResult {
    let cause = match error {
        NbtFileError::Io { source, .. } => source.to_string(),
        other => other.to_string(),
    };
    error!(
        "Failed to read player data for {} ({}) from {}: {cause}; the player was disconnected \
         and nothing was written",
        request.name,
        request.uuid,
        error.path().display()
    );
    PlayerLoadResult::Unavailable {
        error: error.to_string(),
    }
}

/// Renames an adopted offline-UUID file to `<file>.offline-read` (Spigot). A failure only
/// means the file is consulted again on the next join, before the player's own file exists.
fn mark_offline_read(path: &Path) {
    let mut renamed = path.as_os_str().to_owned();
    renamed.push(OFFLINE_READ);
    if let Err(e) = fs::rename(path, &renamed) {
        warn!(
            "Failed to rename {} to {}: {e}",
            path.display(),
            Path::new(&renamed).display()
        );
    }
}

/// The compound elements of the list `key` (other elements are skipped); empty when the key is
/// absent or not a list.
fn compounds(raw: &Compound, key: &str) -> Vec<Compound> {
    raw.list(key)
        .unwrap_or_default()
        .iter()
        .filter_map(|tag| tag.as_compound().cloned())
        .collect()
}

/// A list tag of compounds.
fn compound_list(entries: &[Compound]) -> Tag {
    Tag::List(entries.iter().cloned().map(Tag::Compound).collect())
}

/// `values` as an array, only when it has exactly `N` elements (vanilla `Util.fixedSize`).
fn exactly<T, const N: usize>(values: Option<Vec<T>>) -> Option<[T; N]> {
    values?.try_into().ok()
}

/// The elements of a numeric collection as `Number.floatValue()` of each boxed element (the
/// conversion vanilla's `Vec2` codec applies), so a long converts to a float in one rounding.
#[allow(clippy::cast_precision_loss)] // Java's `(float) int` and `(float) long`
fn boxed_floats(tag: &Tag) -> Option<Vec<f32>> {
    match tag {
        Tag::List(items) => items.iter().map(Tag::to_float).collect(),
        Tag::ByteArray(values) => Some(values.iter().map(|&v| f32::from(v)).collect()),
        Tag::IntArray(values) => Some(values.iter().map(|&v| v as f32).collect()),
        Tag::LongArray(values) => Some(values.iter().map(|&v| v as f32).collect()),
        _ => None,
    }
}

/// `Number.intValue()` of a numeric tag's boxed value, which is how `Codec.INT` reads NBT:
/// integers keep their low 32 bits and floats are truncated toward zero (saturating, NaN to
/// 0). `CompoundTag.getInt`, by contrast, floors floats ([`Tag::to_int`]).
#[allow(clippy::cast_possible_truncation)] // Java's narrowing and float-to-int casts
fn boxed_int(tag: &Tag) -> Option<i32> {
    Some(match *tag {
        Tag::Byte(v) => i32::from(v),
        Tag::Short(v) => i32::from(v),
        Tag::Int(v) => v,
        Tag::Long(v) => v as i32,
        Tag::Float(v) => v as i32,
        Tag::Double(v) => v as i32,
        _ => return None,
    })
}

/// A numeric collection as `Codec.INT_STREAM` reads it over NBT (`NbtOps.getIntStream`): an
/// int array as is, any other collection element by element with [`boxed_int`].
#[allow(clippy::cast_possible_truncation)] // Java's `(int) long`
fn boxed_ints(tag: &Tag) -> Option<Vec<i32>> {
    match tag {
        Tag::IntArray(values) => Some(values.clone()),
        Tag::ByteArray(values) => Some(values.iter().map(|&v| i32::from(v)).collect()),
        Tag::LongArray(values) => Some(values.iter().map(|&v| v as i32).collect()),
        Tag::List(items) => items.iter().map(boxed_int).collect(),
        _ => None,
    }
}

/// An identifier in canonical `namespace:path` form, or `None` if vanilla's `Identifier`
/// codec rejects it. Like vanilla's parser, a leading `:` means the default namespace.
fn canonical_identifier(text: &str) -> Option<String> {
    let id = match text.strip_prefix(':') {
        Some(path) => Identifier::minecraft(path),
        None => Identifier::parse(text),
    };
    id.ok().map(|id| id.as_str().to_owned())
}

/// Paper's world UUID: both halves must be numeric (`ValueInput.getLong`).
fn world_uuid(raw: &Compound) -> Option<Uuid> {
    let most = raw.long("WorldUUIDMost")?;
    let least = raw.long("WorldUUIDLeast")?;
    Some(Uuid::from_u64_pair(
        most.cast_unsigned(),
        least.cast_unsigned(),
    ))
}

/// `abilities` as vanilla's `Abilities.Packed` codec reads it: a missing key takes its
/// default; a present key of the wrong type fails the whole codec, which leaves every ability
/// at its default. Flags are `Codec.BOOL` over NBT (`doubleValue() != 0`), speeds
/// `Codec.FLOAT`.
fn abilities(tag: Option<&Tag>) -> StoredAbilities {
    let defaults = StoredAbilities::default();
    let Some(Tag::Compound(stored)) = tag else {
        return defaults;
    };
    let flag = |key: &str, default: bool| match stored.get(key) {
        None => Some(default),
        Some(value) => value.to_double().map(|v| v != 0.0),
    };
    let speed = |key: &str, default: f32| match stored.get(key) {
        None => Some(default),
        Some(value) => value.to_float(),
    };
    let decoded = || {
        Some(StoredAbilities {
            invulnerable: flag("invulnerable", defaults.invulnerable)?,
            flying: flag("flying", defaults.flying)?,
            may_fly: flag("mayfly", defaults.may_fly)?,
            instabuild: flag("instabuild", defaults.instabuild)?,
            may_build: flag("mayBuild", defaults.may_build)?,
            fly_speed: speed("flySpeed", defaults.fly_speed)?,
            walk_speed: speed("walkSpeed", defaults.walk_speed)?,
        })
    };
    decoded().unwrap_or(defaults)
}

/// `LastDeathLocation` as vanilla's `GlobalPos` codec reads it: `{dimension, pos}`, both
/// required, `pos` any numeric collection of exactly 3 elements.
fn last_death_location(raw: &Compound) -> Option<(String, [i32; 3])> {
    let location = raw.compound("LastDeathLocation")?;
    let dimension = canonical_identifier(location.string("dimension")?)?;
    let pos = exactly(location.get("pos").and_then(boxed_ints))?;
    Some((dimension, pos))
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

/// Sets the stored vehicle's position to the player's (R64). Only an existing
/// `RootVehicle.Entity` compound is changed; nothing is created.
fn move_root_vehicle(doc: &mut Compound, pos: [f64; 3]) {
    if let Some(vehicle) = doc
        .compound_mut("RootVehicle")
        .and_then(|root| root.compound_mut("Entity"))
    {
        vehicle.insert("Pos", doubles(pos));
    }
}

/// Whether two positions are bit-for-bit equal (a `NaN` never matches).
fn same_position(a: [f64; 3], b: [f64; 3]) -> bool {
    a.iter()
        .zip(b.iter())
        .all(|(x, y)| x.to_bits() == y.to_bits() && !x.is_nan())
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

/// A UUID from vanilla's `UUIDUtil.CODEC` NBT form ([`uuid_ints`]'s inverse). Any count other
/// than four is `None`.
fn uuid_from_ints(words: &[i32]) -> Option<Uuid> {
    let words: [i32; 4] = words.try_into().ok()?;
    let mut bytes = [0u8; 16];
    for (chunk, word) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(words) {
        *chunk = word.to_be_bytes();
    }
    Some(Uuid::from_bytes(bytes))
}

/// A riding player's saved vehicle stack (SK-R): the entity the player directly rides and
/// the whole root vehicle with its non-player passengers.
///
/// Vanilla writes it on logout or autosave only while the player rides a vehicle whose root
/// carries exactly one player: `Attach` is the directly ridden entity's UUID
/// (`UUIDUtil.CODEC`: four big-endian ints) and `Entity` is the root vehicle's full NBT, with
/// its other passengers nested under `Passengers`. Players are never serialized there.
///
/// `Entity` stays opaque: the entity codec owns its meaning. This type only separates the
/// two keys, so a later slice can find the attachment point without decoding the stack.
#[derive(Clone, Debug, PartialEq)]
pub struct RootVehicle {
    /// `Attach`: the UUID of the entity the player directly rides.
    attach: Uuid,
    /// `Entity`: the root vehicle and its non-player passengers, as stored.
    entity: Compound,
}

impl RootVehicle {
    /// Reads the `RootVehicle` compound of a player document; `None` when the key is absent
    /// or malformed. Nothing is removed or created.
    pub fn from_document(document: &Compound) -> Option<Self> {
        Self::decode(document.compound(ROOT_VEHICLE)?)
    }

    /// Reads a `RootVehicle` compound: `Attach` must be vanilla's UUID form (an int array of
    /// four, most significant word first) and `Entity` a compound. Anything else is `None`,
    /// never a panic.
    pub fn decode(raw: &Compound) -> Option<Self> {
        let attach = match raw.get("Attach")? {
            Tag::IntArray(words) => uuid_from_ints(words)?,
            _ => return None,
        };
        let entity = raw.compound("Entity")?.clone();
        Some(Self { attach, entity })
    }

    /// `Attach`: the UUID of the entity the player directly rides.
    pub fn attach(&self) -> Uuid {
        self.attach
    }

    /// `Entity`: the full root vehicle NBT, with its non-player passengers.
    pub fn entity(&self) -> &Compound {
        &self.entity
    }

    /// Encodes the stack as a `RootVehicle` compound: `Attach` as an int array and `Entity`
    /// as stored (nested passengers included). Other keys of a stored `RootVehicle` are not
    /// part of the value; [`store`](Self::store) keeps them.
    pub fn encode(&self) -> Compound {
        Compound::new()
            .with("Attach", Tag::IntArray(uuid_ints(self.attach)))
            .with("Entity", Tag::Compound(self.entity.clone()))
    }

    /// Writes the stack under `RootVehicle`, keeping any other key of an existing compound.
    ///
    /// This is a writer, unlike [`from_document`](Self::from_document): it creates the
    /// compound when the key is missing and replaces a stored value of another type (the
    /// `compound_entry` rule). A caller with no stack must not call it, so a missing
    /// `RootVehicle` is never created by a path that has nothing to write.
    pub fn store(&self, document: &mut Compound) {
        let root = document.compound_entry(ROOT_VEHICLE);
        root.insert("Attach", Tag::IntArray(uuid_ints(self.attach)));
        root.insert("Entity", Tag::Compound(self.entity.clone()));
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use plank_ports::{LevelId, PlayerFields, PlayerItems};

    use super::*;

    fn stored(doc: &Compound) -> StoredPlayer {
        extract_stored(doc)
    }

    fn fields() -> PlayerFields {
        PlayerFields {
            dimension: LevelId::OVERWORLD,
            pos: [1.5, 64.0, -2.5],
            rotation: [90.0, 10.0],
            motion: [0.0; 3],
            fall_distance: 0.0,
            on_ground: true,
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
            selected_slot: 4,
            health_reset: false,
            items: None,
            recipe_book: None,
            stats_json: None,
            advancements_json: None,
        }
    }

    fn new_player_save() -> PlayerSave {
        PlayerSave {
            raw: None,
            fields: fields(),
            name: "Alex".to_owned(),
            world_uuid: None,
            login_ms: 1_000,
        }
    }

    #[test]
    fn an_empty_document_has_vanilla_defaults() {
        let player = stored(&Compound::new());
        assert_eq!(player, StoredPlayer::default());
        assert_eq!(player.selected_slot, 0);
        assert!(player.abilities.may_build);
    }

    #[test]
    #[allow(clippy::float_cmp)] // exact conversions
    fn vectors_accept_any_numeric_collection_of_the_right_size() {
        let cases: [(&str, Tag, Option<[f64; 3]>); 9] = [
            (
                "doubles",
                doubles([1.5, -60.0, 2.25]),
                Some([1.5, -60.0, 2.25]),
            ),
            (
                "floats",
                Tag::List(vec![Tag::Float(1.5), Tag::Float(-60.0), Tag::Float(0.1)]),
                Some([1.5, -60.0, f64::from(0.1f32)]),
            ),
            (
                "mixed",
                Tag::List(vec![Tag::Byte(1), Tag::Long(-60), Tag::Short(3)]),
                Some([1.0, -60.0, 3.0]),
            ),
            (
                "int array",
                Tag::IntArray(vec![7, -60, -6]),
                Some([7.0, -60.0, -6.0]),
            ),
            (
                "byte array",
                Tag::ByteArray(vec![1, 2, 3]),
                Some([1.0, 2.0, 3.0]),
            ),
            (
                "long array",
                Tag::LongArray(vec![1, 2, 3]),
                Some([1.0, 2.0, 3.0]),
            ),
            (
                "two elements",
                Tag::List(vec![Tag::Double(1.0), Tag::Double(2.0)]),
                None,
            ),
            (
                "strings",
                Tag::List(vec![Tag::from("1"), Tag::from("2"), Tag::from("3")]),
                None,
            ),
            ("a compound", Tag::Compound(Compound::new()), None),
        ];
        for (name, tag, expected) in cases {
            let player = stored(&Compound::new().with("Pos", tag.clone()).with("Motion", tag));
            assert_eq!(player.pos, expected, "{name}");
            assert_eq!(player.motion, expected, "{name}");
        }
        let four = stored(&Compound::new().with("Pos", Tag::IntArray(vec![1, 2, 3, 4])));
        assert_eq!(four.pos, None);
        let empty = stored(&Compound::new().with("Pos", Tag::List(vec![])));
        assert_eq!(empty.pos, None);
        // Non-finite values are kept: the application sanitises (R62).
        let nan = stored(&Compound::new().with("Pos", doubles([f64::NAN, 0.0, 0.0])));
        assert!(nan.pos.is_some_and(|p| p[0].is_nan()));
    }

    #[test]
    #[allow(clippy::float_cmp, clippy::cast_precision_loss)] // exact conversions
    fn rotation_converts_each_element_once() {
        let rotation = |tag: Tag| stored(&Compound::new().with("Rotation", tag)).rotation;
        assert_eq!(
            rotation(Tag::List(vec![Tag::Float(725.0), Tag::Float(-100.0)])),
            Some([725.0, -100.0])
        );
        assert_eq!(
            rotation(Tag::List(vec![Tag::Double(0.1), Tag::Double(0.2)])),
            Some([0.1, 0.2])
        );
        assert_eq!(rotation(Tag::IntArray(vec![90, 45])), Some([90.0, 45.0]));
        assert_eq!(rotation(Tag::ByteArray(vec![-1, 1])), Some([-1.0, 1.0]));
        // `(float) long` rounds once; going through `double` first would round twice.
        let long = (1i64 << 54) + (1 << 30) + 1;
        assert_eq!(
            rotation(Tag::LongArray(vec![long, 0])),
            Some([long as f32, 0.0])
        );
        assert_eq!(
            rotation(Tag::List(vec![Tag::Long(long), Tag::Int(0)])),
            Some([long as f32, 0.0])
        );
        assert_eq!(rotation(Tag::List(vec![Tag::Float(1.0)])), None);
        assert_eq!(rotation(Tag::from("0 0")), None);
    }

    #[test]
    fn scalar_values_are_read_leniently() {
        let player = stored(
            &Compound::new()
                .with("OnGround", 1i32)
                .with("SelectedItemSlot", 4.7f64)
                .with("Health", 5i16)
                .with("PortalCooldown", 300i64)
                .with("playerGameType", 2i64)
                .with("previousPlayerGameType", 1.9f32),
        );
        assert!(player.on_ground);
        // `getIntOr` floors; `Codec.INT` truncates.
        assert_eq!(player.selected_slot, 4);
        assert_eq!(player.health, Some(5.0));
        assert_eq!(player.portal_cooldown, 300);
        assert_eq!(player.game_type, Some(2));
        assert_eq!(player.previous_game_type, Some(1));

        let odd = stored(
            &Compound::new()
                .with("OnGround", 256i32)
                .with("playerGameType", "creative")
                .with("previousPlayerGameType", -0.5f64)
                .with("SelectedItemSlot", -0.5f64),
        );
        // `byteValue() != 0`: 256 is false, as in vanilla.
        assert!(!odd.on_ground);
        assert_eq!(odd.game_type, None);
        assert_eq!(odd.previous_game_type, Some(0));
        assert_eq!(odd.selected_slot, -1);
        // Out-of-range ids are kept raw; `GameType.byId` is the application's.
        let raw = stored(&Compound::new().with("playerGameType", 9i32));
        assert_eq!(raw.game_type, Some(9));
    }

    #[test]
    fn game_types_use_number_int_value() {
        assert_eq!(boxed_int(&Tag::Long(1 << 32 | 3)), Some(3));
        assert_eq!(boxed_int(&Tag::Double(-1.5)), Some(-1));
        assert_eq!(boxed_int(&Tag::Float(f32::NAN)), Some(0));
        assert_eq!(boxed_int(&Tag::Double(1e20)), Some(i32::MAX));
        assert_eq!(boxed_int(&Tag::from("1")), None);
    }

    #[test]
    fn dimensions_are_canonical_identifiers() {
        let dimension = |text: &str| stored(&Compound::new().with("Dimension", text)).dimension;
        assert_eq!(
            dimension("minecraft:overworld").as_deref(),
            Some("minecraft:overworld")
        );
        assert_eq!(
            dimension("overworld").as_deref(),
            Some("minecraft:overworld")
        );
        assert_eq!(dimension(":the_end").as_deref(), Some("minecraft:the_end"));
        assert_eq!(dimension("custom:a/b").as_deref(), Some("custom:a/b"));
        for invalid in ["Overworld", "a:b:c", "", "minecraft:", ":a:b", "bad name"] {
            assert_eq!(dimension(invalid), None, "{invalid}");
        }
        let numeric = stored(&Compound::new().with("Dimension", 0i32));
        assert_eq!(numeric.dimension, None);
    }

    #[test]
    fn world_uuid_needs_both_halves() {
        let world = Uuid::parse_str("c56c6bc4-95b6-4870-a54c-0a81c3b0d62d").unwrap();
        let (most, least) = world.as_u64_pair();
        let both = Compound::new()
            .with("WorldUUIDMost", most.cast_signed())
            .with("WorldUUIDLeast", least.cast_signed());
        assert_eq!(stored(&both).world_uuid, Some(world));
        let mut only_most = both.clone();
        only_most.remove("WorldUUIDLeast");
        assert_eq!(stored(&only_most).world_uuid, None);
        let mut text = both;
        text.insert("WorldUUIDMost", "c56c6bc4");
        assert_eq!(stored(&text).world_uuid, None);
        let ints = Compound::new()
            .with("WorldUUIDMost", 1i32)
            .with("WorldUUIDLeast", 2i32);
        assert_eq!(stored(&ints).world_uuid, Some(Uuid::from_u64_pair(1, 2)));
    }

    #[test]
    #[allow(clippy::float_cmp)] // exact constants
    fn abilities_follow_the_vanilla_codec() {
        let read = |c: Compound| stored(&Compound::new().with("abilities", c)).abilities;
        let partial = read(
            Compound::new()
                .with("flying", 1i8)
                .with("mayfly", 2i32)
                .with("flySpeed", 0.1f64),
        );
        assert!(partial.flying && partial.may_fly);
        assert!(!partial.invulnerable && !partial.instabuild);
        assert!(partial.may_build);
        assert_eq!(partial.fly_speed, 0.1);
        assert_eq!(partial.walk_speed, 0.1);
        // `Codec.BOOL` is `doubleValue() != 0`: 256 is true and 0.5 is true.
        let wide = read(
            Compound::new()
                .with("invulnerable", 256i32)
                .with("instabuild", 0.5f64)
                .with("mayBuild", 0i8),
        );
        assert!(wide.invulnerable && wide.instabuild && !wide.may_build);
        // One key of the wrong type makes the whole compound fall back to the defaults.
        let broken = read(
            Compound::new()
                .with("flying", 1i8)
                .with("walkSpeed", "fast"),
        );
        assert_eq!(broken, StoredAbilities::default());
        let not_a_compound = stored(&Compound::new().with("abilities", 1i8));
        assert_eq!(not_a_compound.abilities, StoredAbilities::default());
    }

    #[test]
    fn last_death_location_follows_the_global_pos_codec() {
        let read =
            |c: Compound| stored(&Compound::new().with("LastDeathLocation", c)).last_death_location;
        let location = |pos: Tag| {
            Compound::new()
                .with("pos", pos)
                .with("dimension", "minecraft:overworld")
        };
        let expected = Some(("minecraft:overworld".to_owned(), [-4, -60, -8]));
        assert_eq!(read(location(Tag::IntArray(vec![-4, -60, -8]))), expected);
        assert_eq!(
            read(location(Tag::List(vec![
                Tag::Int(-4),
                Tag::Double(-60.9),
                Tag::Float(-8.5)
            ]))),
            expected
        );
        assert_eq!(read(location(Tag::LongArray(vec![-4, -60, -8]))), expected);
        assert_eq!(read(location(Tag::IntArray(vec![1, 2]))), None);
        assert_eq!(
            read(Compound::new().with("pos", Tag::IntArray(vec![1, 2, 3]))),
            None
        );
        assert_eq!(
            read(
                Compound::new()
                    .with("pos", Tag::IntArray(vec![1, 2, 3]))
                    .with("dimension", "Not Valid")
            ),
            None
        );
    }

    #[test]
    fn uuids_are_stored_most_significant_first() {
        // DiffJoin's UUID as Paper wrote it.
        let uuid = Uuid::parse_str("201f0b0e-bde0-323f-9155-8fbd93ba7e75").unwrap();
        assert_eq!(
            uuid_ints(uuid),
            [538_905_358, -1_109_380_545, -1_856_663_619, -1_816_494_475]
        );
    }

    #[test]
    fn a_new_player_gets_only_the_owned_keys() {
        let uuid = Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
        let doc = merge_player(&new_player_save(), uuid, 2_000);
        let keys: Vec<&str> = doc.iter().map(|(k, _)| k).collect();
        assert_eq!(
            keys,
            [
                "Pos",
                "Motion",
                "Rotation",
                "fall_distance",
                "OnGround",
                "UUID",
                "DataVersion",
                "SelectedItemSlot",
                "abilities",
                "playerGameType",
                "previousPlayerGameType",
                "Dimension",
                "bukkit",
                "Paper",
            ]
        );
        let bukkit = doc.compound("bukkit").unwrap();
        assert_eq!(bukkit.string("lastKnownName"), Some("Alex"));
        assert_eq!(bukkit.get("lastPlayed"), Some(&Tag::Long(2_000)));
        assert_eq!(bukkit.get("firstPlayed"), Some(&Tag::Long(1_000)));
        let paper = doc.compound("Paper").unwrap();
        assert_eq!(paper.get("LastLogin"), Some(&Tag::Long(1_000)));
        assert_eq!(paper.get("LastSeen"), Some(&Tag::Long(2_000)));
        // What is stored reads back as what was saved.
        let back = extract_stored(&doc);
        assert_eq!(back.pos, Some([1.5, 64.0, -2.5]));
        assert_eq!(back.rotation, Some([90.0, 10.0]));
        assert_eq!(back.motion, Some([0.0; 3]));
        assert_eq!(back.dimension.as_deref(), Some(OVERWORLD));
        assert_eq!(back.game_type, Some(1));
        assert_eq!(back.previous_game_type, Some(0));
        assert_eq!(back.abilities, fields().abilities);
        assert_eq!(back.selected_slot, 4);
        assert_eq!(back.world_uuid, None);
        assert_eq!(back.health, None);
    }

    fn stack(slot: i8, id: &str) -> Compound {
        Compound::new()
            .with("Slot", slot)
            .with("id", id)
            .with("count", 1i32)
    }

    #[test]
    fn items_are_extracted_raw() {
        let doc = Compound::new()
            .with(
                INVENTORY,
                Tag::List(vec![
                    Tag::Compound(stack(0, "minecraft:stone")),
                    Tag::Int(7),
                    Tag::Compound(stack(9, "plugin:unknown")),
                ]),
            )
            .with(ENDER_ITEMS, Tag::Int(3))
            .with(
                EQUIPMENT,
                Compound::new().with("head", stack(0, "minecraft:diamond_helmet")),
            )
            .with(RECIPE_BOOK, Compound::new().with("isGuiOpen", true));
        let player = stored(&doc);
        assert_eq!(
            player.inventory,
            [stack(0, "minecraft:stone"), stack(9, "plugin:unknown")]
        );
        assert!(player.ender_items.is_empty(), "not a list");
        assert_eq!(player.equipment.as_ref(), doc.compound(EQUIPMENT));
        assert_eq!(player.recipe_book.as_ref(), doc.compound(RECIPE_BOOK));
    }

    #[test]
    fn items_are_owned_only_when_given() {
        let loaded = Compound::new()
            .with(INVENTORY, Tag::List(vec![Tag::Compound(stack(0, "a:b"))]))
            .with(ENDER_ITEMS, Tag::List(Vec::new()))
            .with(EQUIPMENT, Compound::new().with("feet", stack(0, "c:d")))
            .with(
                RECIPE_BOOK,
                Compound::new().with("recipes", Tag::List(Vec::new())),
            );
        let mut save = new_player_save();
        save.raw = Some(Arc::new(loaded.clone()));
        let kept = merge_player(&save, Uuid::from_u128(1), 5);
        for key in [INVENTORY, ENDER_ITEMS, EQUIPMENT, RECIPE_BOOK] {
            assert_eq!(kept.get(key), loaded.get(key), "{key} kept without items");
        }

        save.fields.items = Some(PlayerItems {
            inventory: vec![stack(3, "minecraft:dirt")],
            ender_items: Vec::new(),
            equipment: Some(Compound::new()),
        });
        save.fields.recipe_book = Some(Compound::new().with("isGuiOpen", false));
        let owned = merge_player(&save, Uuid::from_u128(1), 5);
        assert_eq!(
            owned.get(INVENTORY),
            Some(&Tag::List(vec![Tag::Compound(stack(3, "minecraft:dirt"))]))
        );
        assert_eq!(owned.get(ENDER_ITEMS), Some(&Tag::List(Vec::new())));
        assert_eq!(owned.get(EQUIPMENT), None, "empty equipment is omitted");
        assert_eq!(
            owned.compound(RECIPE_BOOK),
            Some(&Compound::new().with("isGuiOpen", false))
        );
        // Keys that existed keep their place.
        let order = |doc: &Compound| -> Vec<String> {
            doc.iter()
                .map(|(k, _)| k.to_owned())
                .filter(|k| [INVENTORY, ENDER_ITEMS, RECIPE_BOOK].contains(&k.as_str()))
                .collect()
        };
        assert_eq!(order(&owned), order(&loaded));

        // A new player gets vanilla's item keys, in vanilla's order among the owned ones.
        let mut fresh = new_player_save();
        fresh.fields.items = Some(PlayerItems {
            equipment: Some(Compound::new().with("head", stack(0, "minecraft:carved_pumpkin"))),
            ..PlayerItems::default()
        });
        let doc = merge_player(&fresh, Uuid::from_u128(2), 5);
        let keys: Vec<&str> = doc.iter().map(|(k, _)| k).collect();
        let at = |key: &str| keys.iter().position(|k| *k == key).unwrap();
        assert!(at(EQUIPMENT) < at("DataVersion"));
        assert!(at("DataVersion") < at(INVENTORY) && at(INVENTORY) < at("SelectedItemSlot"));
        assert!(at("abilities") < at(ENDER_ITEMS) && at(ENDER_ITEMS) < at("playerGameType"));
        let back = extract_stored(&doc);
        assert!(back.inventory.is_empty() && back.ender_items.is_empty());
        assert_eq!(back.equipment, fresh.fields.items.unwrap().equipment);
    }

    #[test]
    fn a_vehicle_is_moved_only_when_the_player_moved() {
        let vehicle = Compound::new()
            .with("Attach", Tag::IntArray(vec![1, 2, 3, 4]))
            .with(
                "Entity",
                Compound::new()
                    .with("id", "minecraft:horse")
                    .with("Pos", doubles([1.5, 64.0, -2.5]))
                    .with("Motion", doubles([0.0, -0.1, 0.0])),
            );
        let raw = Compound::new()
            .with("Pos", doubles([1.5, 64.0, -2.5]))
            .with("RootVehicle", vehicle.clone());
        let mut save = new_player_save();
        save.raw = Some(Arc::new(raw));
        let uuid = Uuid::nil();

        let unmoved = merge_player(&save, uuid, 0);
        assert_eq!(unmoved.compound("RootVehicle"), Some(&vehicle));

        save.fields.pos = [10.5, 70.0, 3.5];
        let moved = merge_player(&save, uuid, 0);
        let root = moved.compound("RootVehicle").unwrap();
        assert_eq!(root.get("Attach"), vehicle.get("Attach"));
        let entity = root.compound("Entity").unwrap();
        assert_eq!(entity.get("Pos"), Some(&doubles([10.5, 70.0, 3.5])));
        assert_eq!(entity.string("id"), Some("minecraft:horse"));
        assert_eq!(entity.get("Motion"), Some(&doubles([0.0, -0.1, 0.0])));
        let keys: Vec<&str> = entity.iter().map(|(k, _)| k).collect();
        assert_eq!(keys, ["id", "Pos", "Motion"]);

        // A vehicle without an `Entity` compound is left alone; none is created.
        let mut odd = new_player_save();
        odd.raw = Some(Arc::new(
            Compound::new().with("RootVehicle", Compound::new().with("Attach", 1i32)),
        ));
        let doc = merge_player(&odd, uuid, 0);
        assert_eq!(
            doc.compound("RootVehicle"),
            Some(&Compound::new().with("Attach", 1i32))
        );
        assert!(!merge_player(&new_player_save(), uuid, 0).contains_key("RootVehicle"));
    }

    #[test]
    fn a_nan_position_never_counts_as_unchanged() {
        assert!(same_position([1.0, 2.0, 3.0], [1.0, 2.0, 3.0]));
        assert!(!same_position([1.0, 2.0, 3.0], [1.0, 2.0, 3.5]));
        assert!(!same_position([f64::NAN, 2.0, 3.0], [f64::NAN, 2.0, 3.0]));
    }

    #[test]
    fn owned_keys_of_the_wrong_type_are_replaced_in_place() {
        let raw = Compound::new()
            .with("bukkit", "not a compound")
            .with("abilities", 3i32)
            .with("Paper", Tag::List(vec![]))
            .with("Pos", "here");
        let mut save = new_player_save();
        save.raw = Some(Arc::new(raw));
        let doc = merge_player(&save, Uuid::nil(), 5);
        let keys: Vec<&str> = doc.iter().take(4).map(|(k, _)| k).collect();
        assert_eq!(keys, ["bukkit", "abilities", "Paper", "Pos"]);
        assert_eq!(doc.compound("abilities").map(Compound::len), Some(7));
        assert_eq!(
            doc.compound("bukkit").and_then(|b| b.long("firstPlayed")),
            Some(1_000)
        );
    }

    #[test]
    fn corruption_backups_are_named_after_the_file_read() {
        let dir = tempfile::tempdir().unwrap();
        let paths = WorldPaths::new(dir.path());
        let players = paths.players_dir();
        fs::create_dir_all(&players).unwrap();
        let request = PlayerLoadRequest {
            uuid: Uuid::from_u128(1),
            name: "Steve".to_owned(),
            online_mode: true,
        };
        let offline = offline_uuid("Steve");
        fs::write(players.join(format!("{offline}.dat")), b"broken").unwrap();
        let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let result = load_player(&paths, &request, now);
        assert!(
            matches!(result, PlayerLoadResult::Corrupt { .. }),
            "{result:?}"
        );
        assert!(
            players
                .join(format!("{offline}_corrupted_2023-11-14_22-13-20.dat"))
                .is_file()
        );
        // A damaged offline file is not adopted, so it keeps its name.
        assert!(players.join(format!("{offline}.dat")).is_file());
    }

    /// The statistics and advancements files load on their own (vanilla's
    /// `PlayerList.getPlayerStats` / `getPlayerAdvancements`): a missing or damaged `.dat`
    /// still hands both files to the application, and saving them back leaves both files
    /// unchanged.
    #[test]
    fn stats_and_advancements_survive_a_missing_or_corrupt_dat() {
        let stats = r#"{"stats":{"minecraft:custom":{"minecraft:time_since_rest":73500}},"DataVersion":5023}"#;
        let advancements = r#"{"minecraft:story/root":{"done":true,"progress":["impossible"]}}"#;
        for corrupt in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let paths = WorldPaths::new(dir.path());
            let uuid = Uuid::from_u128(7);
            for (path, text) in [
                (paths.stats_file(&uuid), stats),
                (paths.advancements_file(&uuid), advancements),
            ] {
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(&path, text).unwrap();
            }
            if corrupt {
                fs::create_dir_all(paths.players_dir()).unwrap();
                fs::write(paths.players_dir().join(format!("{uuid}.dat")), b"broken").unwrap();
            }
            let request = PlayerLoadRequest {
                uuid,
                name: "Steve".to_owned(),
                online_mode: true,
            };
            let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
            let result = load_player(&paths, &request, now);
            let side = match &result {
                PlayerLoadResult::Corrupt { side_files, .. }
                | PlayerLoadResult::NotFound { side_files } => side_files.clone(),
                other => panic!("corrupt={corrupt}: {other:?}"),
            };
            assert_eq!(side.stats_json.as_deref(), Some(stats), "corrupt={corrupt}");
            assert_eq!(
                side.advancements_json.as_deref(),
                Some(advancements),
                "corrupt={corrupt}"
            );
            assert_eq!(side.time_since_rest, Some(73_500), "corrupt={corrupt}");

            // The application hands the loaded texts back on save (as the player does):
            // both files keep their content.
            let mut save = new_player_save();
            save.fields.stats_json = side.stats_json.clone();
            save.fields.advancements_json = side.advancements_json.clone();
            save_player(&paths, uuid, &save, 5).unwrap();
            assert_eq!(
                fs::read_to_string(paths.stats_file(&uuid)).unwrap(),
                stats,
                "corrupt={corrupt}"
            );
            assert_eq!(
                fs::read_to_string(paths.advancements_file(&uuid)).unwrap(),
                advancements,
                "corrupt={corrupt}"
            );
        }
    }

    /// `Motion` and `fall_distance` are saved as given (vanilla's `Entity.saveWithoutId`
    /// stores the current delta movement and fall distance) and read back.
    #[test]
    fn motion_and_fall_distance_are_saved_as_given() {
        let mut save = new_player_save();
        save.fields.motion = [0.25, -1.5, -0.5];
        save.fields.fall_distance = 17.5;
        let doc = merge_player(&save, Uuid::from_u128(3), 5);
        assert_eq!(doc.get("Motion"), Some(&doubles([0.25, -1.5, -0.5])));
        assert_eq!(doc.get("fall_distance"), Some(&Tag::Double(17.5)));
        let back = extract_stored(&doc);
        assert_eq!(back.motion, Some([0.25, -1.5, -0.5]));
    }

    #[test]
    fn dimension_is_the_players_level() {
        for (level, name) in [
            (LevelId::OVERWORLD, "minecraft:overworld"),
            (LevelId::NETHER, "minecraft:the_nether"),
            (LevelId::END, "minecraft:the_end"),
            (LevelId(9), "minecraft:overworld"),
        ] {
            let mut save = new_player_save();
            save.fields.dimension = level;
            let doc = merge_player(&save, Uuid::from_u128(1), 2_000);
            assert_eq!(doc.string("Dimension"), Some(name), "{level:?}");
        }
    }

    /// A root vehicle with a nested non-player stack: a boat carrying a horse that
    /// carries a chest minecart. `Attach` names the directly ridden horse.
    fn nested_root_vehicle() -> (Uuid, Compound) {
        let horse = Uuid::from_u128(0x0000_0001_0000_0002_0000_0003_0000_0004);
        let entity = Compound::new()
            .with("id", "minecraft:oak_boat")
            .with("UUID", Tag::IntArray(vec![9, 10, 11, 12]))
            .with("Pos", doubles([1.5, 64.0, -2.5]))
            .with(
                "Passengers",
                Tag::List(vec![Tag::Compound(
                    Compound::new()
                        .with("id", "minecraft:horse")
                        .with("UUID", uuid_ints(horse))
                        .with(
                            "Passengers",
                            Tag::List(vec![Tag::Compound(
                                Compound::new()
                                    .with("id", "minecraft:chest_minecart")
                                    .with("Items", Tag::List(Vec::new())),
                            )]),
                        ),
                )]),
            );
        (horse, entity)
    }

    #[test]
    fn root_vehicle_round_trips_attach_and_nested_passengers() {
        let (attach, entity) = nested_root_vehicle();
        let raw = Compound::new()
            .with("Attach", Tag::IntArray(uuid_ints(attach)))
            .with("Entity", entity.clone());
        let vehicle = RootVehicle::decode(&raw).unwrap();
        assert_eq!(vehicle.attach(), attach);
        assert_eq!(vehicle.entity(), &entity);
        let encoded = vehicle.encode();
        assert_eq!(encoded, raw);
        // `Compound` equality compares entries as a map: check the written order directly.
        let keys: Vec<&str> = encoded.iter().map(|(key, _)| key).collect();
        assert_eq!(keys, ["Attach", "Entity"]);

        let document = Compound::new().with(ROOT_VEHICLE, raw);
        assert_eq!(RootVehicle::from_document(&document), Some(vehicle.clone()));
        // The nested passengers are still there, not just the root.
        let passengers = vehicle.entity().list("Passengers").unwrap();
        let horse = passengers[0].as_compound().unwrap();
        assert_eq!(horse.string("id"), Some("minecraft:horse"));
        assert_eq!(
            horse
                .list("Passengers")
                .unwrap()
                .first()
                .and_then(Tag::as_compound)
                .and_then(|cart| cart.string("id")),
            Some("minecraft:chest_minecart")
        );
    }

    #[test]
    fn uuids_decode_from_hand_written_int_words() {
        // Independent of `uuid_ints`: signed words written out, expected UUIDs as strings.
        let cases: [([i32; 4], &str); 3] = [
            ([0, 0, 0, 0], "00000000-0000-0000-0000-000000000000"),
            ([i32::MIN, -1, 0, 1], "80000000-ffff-ffff-0000-000000000001"),
            (
                [0x1234_5678, 0x1234_5678, 0x1234_5678, 0x1234_5678],
                "12345678-1234-5678-1234-567812345678",
            ),
        ];
        for (words, expected) in cases {
            let raw = Compound::new()
                .with("Attach", Tag::IntArray(words.to_vec()))
                .with("Entity", Compound::new());
            assert_eq!(
                RootVehicle::decode(&raw).unwrap().attach(),
                Uuid::parse_str(expected).unwrap(),
                "{words:?}"
            );
        }
    }

    #[test]
    fn a_missing_root_vehicle_is_absent_and_not_created() {
        let document = Compound::new();
        assert_eq!(RootVehicle::from_document(&document), None);
        assert!(!document.contains_key(ROOT_VEHICLE));
    }

    #[test]
    fn a_malformed_root_vehicle_is_absent_without_panic() {
        let entity = Compound::new().with("id", "minecraft:oak_boat");
        let attach = Tag::IntArray(vec![1, 2, 3, 4]);
        let cases: [(&str, Compound); 5] = [
            ("no Attach", Compound::new().with("Entity", entity.clone())),
            (
                "Attach is a list",
                Compound::new()
                    .with(
                        "Attach",
                        Tag::List(vec![Tag::Int(1), Tag::Int(2), Tag::Int(3), Tag::Int(4)]),
                    )
                    .with("Entity", entity.clone()),
            ),
            (
                "Attach has three ints",
                Compound::new()
                    .with("Attach", Tag::IntArray(vec![1, 2, 3]))
                    .with("Entity", entity.clone()),
            ),
            ("no Entity", Compound::new().with("Attach", attach.clone())),
            (
                "Entity is not a compound",
                Compound::new().with("Attach", attach).with("Entity", 7i32),
            ),
        ];
        for (name, raw) in cases {
            assert_eq!(RootVehicle::decode(&raw), None, "{name}");
        }
        // A `RootVehicle` that is not a compound is skipped, and kept for the next save.
        let document = Compound::new().with(ROOT_VEHICLE, 7i32);
        assert_eq!(RootVehicle::from_document(&document), None);
        assert!(document.contains_key(ROOT_VEHICLE));
    }

    #[test]
    fn storing_a_root_vehicle_keeps_other_keys_of_the_compound() {
        let (attach, entity) = nested_root_vehicle();
        let vehicle = RootVehicle { attach, entity };
        let mut document = Compound::new().with(
            ROOT_VEHICLE,
            Compound::new()
                .with("PluginKey", "kept")
                .with("Attach", Tag::IntArray(vec![0, 0, 0, 0])),
        );
        vehicle.store(&mut document);
        let root = document.compound(ROOT_VEHICLE).unwrap();
        assert_eq!(root.string("PluginKey"), Some("kept"));
        assert_eq!(root.get("Attach"), Some(&Tag::IntArray(uuid_ints(attach))));
        assert_eq!(root.compound("Entity"), Some(&vehicle.entity));
        assert_eq!(RootVehicle::from_document(&document), Some(vehicle));
    }

    #[test]
    fn storing_a_root_vehicle_creates_or_replaces_the_compound() {
        let (attach, entity) = nested_root_vehicle();
        let vehicle = RootVehicle { attach, entity };

        // Missing: the writer creates the compound (the read side never does).
        let mut document = Compound::new();
        vehicle.store(&mut document);
        let root = document.compound(ROOT_VEHICLE).unwrap();
        let keys: Vec<&str> = root.iter().map(|(key, _)| key).collect();
        assert_eq!(keys, ["Attach", "Entity"]);
        assert_eq!(root.get("Attach"), Some(&Tag::IntArray(uuid_ints(attach))));
        assert_eq!(root.compound("Entity"), Some(&vehicle.entity));
        assert_eq!(RootVehicle::from_document(&document), Some(vehicle.clone()));

        // Non-compound: the writer replaces it in place and keeps other document keys.
        let mut document = Compound::new()
            .with(ROOT_VEHICLE, 7i32)
            .with("Other", "kept");
        vehicle.store(&mut document);
        assert_eq!(RootVehicle::from_document(&document), Some(vehicle));
        assert_eq!(document.get("Other"), Some(&Tag::from("kept")));
    }
}
