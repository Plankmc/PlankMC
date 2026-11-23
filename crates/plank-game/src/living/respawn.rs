//! Respawn data (M10 design D31, D32): the player's respawn configuration (key `respawn`:
//! position, angle, forced, dimension), the last death location (`LastDeathLocation`) and
//! the respawn position search (anchor with charge, bed, forced `/spawnpoint`, the world
//! spawn with `respawn_radius` fuzz).
//!
//! W0 stub: the fields and the stub codec. DR (W3) fills the rules.

use plank_nbt::Compound;
use plank_types::BlockPos;

use super::RawKeys;
use crate::world::BlockWorld;

/// The keys of the respawn data.
pub const KEYS: [&str; 2] = ["respawn", "LastDeathLocation"];

/// `ServerPlayer.RespawnConfig`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RespawnConfig {
    /// The block (bed, anchor, or the forced position).
    pub pos: BlockPos,
    /// The stored yaw.
    pub yaw: f32,
    /// The stored pitch.
    pub pitch: f32,
    /// Set by `/spawnpoint` (no block needed).
    pub forced: bool,
}

/// The player's respawn data.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RespawnData {
    /// The respawn configuration, `None` for the world spawn.
    pub config: Option<RespawnConfig>,
    /// `LastDeathLocation`'s position (Plank has one dimension).
    pub last_death: Option<BlockPos>,
    raw: RawKeys,
}

impl RespawnData {
    /// Reads the keys (stub: kept as loaded).
    pub fn from_nbt(nbt: &Compound) -> Self {
        Self {
            raw: RawKeys::read(nbt, &KEYS),
            ..Self::default()
        }
    }

    /// Writes the keys (stub: as loaded).
    pub fn write_nbt(&self, out: &mut Compound) {
        self.raw.write(out);
    }
}

/// Where a respawning player appears (`findRespawnPositionAndUseSpawnBlock`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RespawnTarget {
    /// At a respawn block or the forced position: feet position and angles.
    Block {
        /// Feet position.
        pos: plank_types::Vec3,
        /// Yaw.
        yaw: f32,
        /// Pitch.
        pitch: f32,
    },
    /// The configured block is missing or obstructed: the world spawn, with `game_event` 0.
    Missing,
    /// No configuration: the world spawn with the radius fuzz.
    WorldSpawn,
}

/// The respawn position for `data` (consuming an anchor charge when used).
pub fn respawn_target(world: &mut dyn BlockWorld, data: &RespawnData) -> RespawnTarget {
    let _ = (world, data);
    RespawnTarget::WorldSpawn
}
