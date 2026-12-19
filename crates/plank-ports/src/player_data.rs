//! Player data exchanged with storage.
//!
//! Storage reads the player file, gates it and extracts the raw stored values; the application
//! sanitises them the way vanilla does when it places the player (R62, R63). The whole stored
//! document travels along as an opaque [`Compound`] so a later save can preserve every key the
//! application does not own (R64).
//!
//! Stored items stay raw NBT at this boundary (M7 design D19): storage hands the application
//! the `Inventory`, `EnderItems`, `equipment` and `recipeBook` tags as stored, and the
//! application decodes them with its item codecs and hands encoded entries back in
//! [`PlayerItems`]. Storage never interprets an item, so it needs no item rules.

use std::sync::Arc;

use plank_nbt::Compound;
use uuid::Uuid;

use crate::LevelId;

/// The outcome of loading a player's data (R60, R61).
#[derive(Debug, Clone, PartialEq)]
pub enum PlayerLoadResult {
    /// The data was read and accepted.
    Loaded(Box<PlayerData>),
    /// The player has no saved data (a first join).
    NotFound {
        /// The player's statistics and advancements files, read on their own (vanilla's
        /// `PlayerList.getPlayerStats` / `getPlayerAdvancements` load them whatever happened
        /// to the `.dat`).
        side_files: SideFiles,
    },
    /// The data was saved by a version Plank does not read. The player joins at the spawn and
    /// the file is never written this session.
    Refused {
        /// The stored `DataVersion`, `None` when absent.
        data_version: Option<i32>,
        /// The player's statistics and advancements files, as for [`Self::NotFound`].
        side_files: SideFiles,
    },
    /// Every copy of the data is damaged (backups were made). The player joins as new.
    Corrupt {
        /// What was wrong.
        error: String,
        /// The player's statistics and advancements files, as for [`Self::NotFound`]: they
        /// survive a damaged `.dat`, as vanilla keeps them.
        side_files: SideFiles,
    },
    /// The data could not be read because of an I/O error. The join is refused and nothing is
    /// written or backed up.
    Unavailable {
        /// The I/O error.
        error: String,
    },
}

/// A player's statistics and advancements files (`players/stats/<uuid>.json` and
/// `players/advancements/<uuid>.json`), read independently of the `.dat`: each is `None`
/// when it does not exist or cannot be read.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SideFiles {
    /// The statistics file, verbatim.
    pub stats_json: Option<String>,
    /// The advancements file, verbatim.
    pub advancements_json: Option<String>,
    /// The `minecraft:time_since_rest` statistic of the statistics file, in ticks.
    pub time_since_rest: Option<i32>,
}

/// A player's accepted saved data.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerData {
    /// The values the application uses, as stored (not sanitised yet).
    pub stored: StoredPlayer,
    /// The whole stored document; opaque to the application, handed back in [`PlayerSave`].
    pub raw: Arc<Compound>,
}

/// The raw values of a player file the application uses.
///
/// Vectors are read leniently from any numeric collection with the right element count
/// (otherwise `None`); nothing is clamped or validated here: the application sanitises.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StoredPlayer {
    /// `Pos`: feet position.
    pub pos: Option<[f64; 3]>,
    /// `Rotation`: yaw and pitch in degrees.
    pub rotation: Option<[f32; 2]>,
    /// `Motion`: velocity in blocks per tick.
    pub motion: Option<[f64; 3]>,
    /// `OnGround`.
    pub on_ground: bool,
    /// `Dimension`, e.g. `minecraft:overworld`.
    pub dimension: Option<String>,
    /// `WorldUUIDMost`/`WorldUUIDLeast` (Paper): the world the player was saved in.
    pub world_uuid: Option<Uuid>,
    /// `playerGameType`, if numeric.
    pub game_type: Option<i32>,
    /// `previousPlayerGameType`, if numeric.
    pub previous_game_type: Option<i32>,
    /// `abilities`.
    pub abilities: StoredAbilities,
    /// `SelectedItemSlot`.
    pub selected_slot: i32,
    /// `Health`.
    pub health: Option<f32>,
    /// `LastDeathLocation`: dimension and block position.
    pub last_death_location: Option<(String, [i32; 3])>,
    /// `PortalCooldown`.
    pub portal_cooldown: i32,
    /// `Inventory`: the stored entries (`ItemStackWithSlot` compounds, each with its `Slot`
    /// byte), verbatim and in disk order. Empty when the key is absent or not a list;
    /// elements that are not compounds are skipped, as vanilla's list codec does.
    pub inventory: Vec<Compound>,
    /// `EnderItems`: like [`Self::inventory`].
    pub ender_items: Vec<Compound>,
    /// `equipment` (`feet`, `legs`, `chest`, `head`, `offhand`, `body`, `saddle`), verbatim;
    /// `None` when absent or not a compound.
    pub equipment: Option<Compound>,
    /// `recipeBook`, verbatim; `None` when absent or not a compound.
    pub recipe_book: Option<Compound>,
    /// The `minecraft:time_since_rest` statistic of the player's statistics file, in ticks
    /// (M11c1 PH); `None` when there is no file or no such entry. Not part of the player
    /// document: the storage adapter reads the file next to it.
    pub time_since_rest: Option<i32>,
    /// The player's statistics file (`players/stats/<uuid>.json`), verbatim; `None` when it
    /// does not exist or cannot be read.
    pub stats_json: Option<String>,
    /// The player's advancements file (`players/advancements/<uuid>.json`), verbatim; `None`
    /// when it does not exist or cannot be read.
    pub advancements_json: Option<String>,
}

/// A player's `abilities` compound.
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // mirrors the stored compound field by field
pub struct StoredAbilities {
    /// `invulnerable`.
    pub invulnerable: bool,
    /// `flying`.
    pub flying: bool,
    /// `mayfly`.
    pub may_fly: bool,
    /// `instabuild`.
    pub instabuild: bool,
    /// `mayBuild`.
    pub may_build: bool,
    /// `flySpeed`.
    pub fly_speed: f32,
    /// `walkSpeed`.
    pub walk_speed: f32,
}

impl Default for StoredAbilities {
    /// Vanilla's `Abilities` defaults: only `mayBuild`, fly speed 0.05, walk speed 0.1.
    fn default() -> Self {
        Self {
            invulnerable: false,
            flying: false,
            may_fly: false,
            instabuild: false,
            may_build: true,
            fly_speed: 0.05,
            walk_speed: 0.1,
        }
    }
}

/// The player values the application owns and writes on save (R64).
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerFields {
    /// The level the player is in, written as `Dimension`. A level that names no vanilla
    /// level is written as the overworld.
    pub dimension: LevelId,
    /// Feet position.
    pub pos: [f64; 3],
    /// Yaw and pitch in degrees.
    pub rotation: [f32; 2],
    /// `Motion`: velocity in blocks per tick (vanilla stores the current delta movement).
    pub motion: [f64; 3],
    /// `fall_distance`: the distance fallen since the last reset, in blocks.
    pub fall_distance: f64,
    /// Whether the player stands on the ground.
    pub on_ground: bool,
    /// The game mode id (`playerGameType`).
    pub game_type: i32,
    /// The previous game mode id; `None` removes `previousPlayerGameType`.
    pub previous_game_type: Option<i32>,
    /// The abilities to write.
    pub abilities: StoredAbilities,
    /// The selected hotbar slot.
    pub selected_slot: i32,
    /// Whether the player was reset to full health this session (D12), which writes
    /// `Health 20f` and `DeathTime 0s`.
    pub health_reset: bool,
    /// The player's items. `None` leaves the loaded `Inventory`, `EnderItems` and
    /// `equipment` keys exactly as they were (an application that does not manage items yet);
    /// `Some` owns the three keys.
    pub items: Option<PlayerItems>,
    /// The recipe book. `None` leaves the loaded `recipeBook` as it was; `Some` replaces it.
    pub recipe_book: Option<Compound>,
    /// The statistics file to write (`players/stats/<uuid>.json`), verbatim; `None` leaves it
    /// untouched.
    pub stats_json: Option<String>,
    /// The advancements file to write (`players/advancements/<uuid>.json`), verbatim; `None`
    /// leaves it untouched.
    pub advancements_json: Option<String>,
}

/// The item keys a save owns when [`PlayerFields::items`] is `Some` (M7 design D19).
///
/// Entries are `ItemStackWithSlot` compounds as the application encoded them, including any
/// entry it could not decode (a locked slot), written back unchanged in its slot.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlayerItems {
    /// `Inventory` entries (`Slot` 0-35), only non-empty stacks; written even when empty.
    pub inventory: Vec<Compound>,
    /// `EnderItems` entries (`Slot` 0-26); written even when empty.
    pub ender_items: Vec<Compound>,
    /// `equipment`; the key is removed when `None` or empty, as vanilla omits it.
    pub equipment: Option<Compound>,
}

/// A player save request.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerSave {
    /// The document loaded for this player, merged with `fields`; `None` for a new player.
    pub raw: Option<Arc<Compound>>,
    /// The owned values.
    pub fields: PlayerFields,
    /// The player's name (`bukkit.lastKnownName`).
    pub name: String,
    /// The world UUID of the level the player is in ([`crate::WorldInfo::world_uuid_of`]);
    /// `None` removes `WorldUUIDMost`/`WorldUUIDLeast`.
    pub world_uuid: Option<Uuid>,
    /// When the player logged in, in milliseconds since the Unix epoch (`Paper.LastLogin`).
    pub login_ms: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::float_cmp)] // exact constants
    fn ability_defaults_are_vanillas() {
        let abilities = StoredAbilities::default();
        assert!(abilities.may_build);
        assert!(!abilities.invulnerable && !abilities.flying);
        assert!(!abilities.may_fly && !abilities.instabuild);
        assert_eq!(abilities.fly_speed, 0.05);
        assert_eq!(abilities.walk_speed, 0.1);
        assert_eq!(StoredPlayer::default().abilities, abilities);
        let stored = StoredPlayer::default();
        assert!(stored.inventory.is_empty() && stored.ender_items.is_empty());
        assert_eq!((stored.equipment, stored.recipe_book), (None, None));
    }
}
