//! Player data exchanged with storage.
//!
//! Storage reads the player file, gates it and extracts the raw stored values; the application
//! sanitises them the way vanilla does when it places the player (R62, R63). The whole stored
//! document travels along as an opaque [`Compound`] so a later save can preserve every key the
//! application does not own (R64).

use std::sync::Arc;

use plank_nbt::Compound;
use uuid::Uuid;

/// The outcome of loading a player's data (R60, R61).
#[derive(Debug, Clone, PartialEq)]
pub enum PlayerLoadResult {
    /// The data was read and accepted.
    Loaded(Box<PlayerData>),
    /// The player has no saved data (a first join).
    NotFound,
    /// The data was saved by a version Plank does not read. The player joins at the spawn and
    /// the file is never written this session.
    Refused {
        /// The stored `DataVersion`, `None` when absent.
        data_version: Option<i32>,
    },
    /// Every copy of the data is damaged (backups were made). The player joins as new.
    Corrupt {
        /// What was wrong.
        error: String,
    },
    /// The data could not be read because of an I/O error. The join is refused and nothing is
    /// written or backed up.
    Unavailable {
        /// The I/O error.
        error: String,
    },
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
    /// Feet position.
    pub pos: [f64; 3],
    /// Yaw and pitch in degrees.
    pub rotation: [f32; 2],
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
    /// The world the player is in; `None` removes `WorldUUIDMost`/`WorldUUIDLeast`.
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
    }
}
