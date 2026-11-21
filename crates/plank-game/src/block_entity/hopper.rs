//! Hoppers (M9b design D23, D29; structs and codecs package BE, the tick package HO): the
//! live state (`TransferCooldown` and the game time of the last tick) and the ticker (push,
//! then pull, Paper's cooldown rules).
//!
//! # Keys and types (spike S1)
//!
//! `TransferCooldown` is an Int, −1 for a fresh hopper and for a compound without it; the
//! game time of the hopper's last tick (`tickedGameTime`) is not saved. The five slots
//! (`Items`) belong to the store's container part, whose `setItem` and `removeItem` count no
//! `setChanged` for hoppers.
//!
//! The ticker is a W0 stub (package HO).

use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use super::numeric_int;
use crate::world::BlockWorld;

/// Number of slots.
pub const SLOTS: usize = 5;
/// `TransferCooldown`.
pub const TRANSFER_COOLDOWN: &str = "TransferCooldown";
/// The cooldown of a fresh hopper and of a compound without the key.
pub const DEFAULT_COOLDOWN: i32 = -1;

/// A hopper's own live keys (the store's [`super::LiveState::Hopper`] keeps them beside the
/// five slots).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HopperLive {
    /// `TransferCooldown` (vanilla's `cooldownTime`).
    pub cooldown: i32,
    /// The game time of the hopper's last tick (`tickedGameTime`, not saved).
    pub ticked_game_time: i64,
}

impl Default for HopperLive {
    /// A fresh hopper: cooldown −1, never ticked.
    fn default() -> Self {
        Self {
            cooldown: DEFAULT_COOLDOWN,
            ticked_game_time: 0,
        }
    }
}

impl HopperLive {
    /// Decodes the keys this kind owns from a block entity's NBT (`loadAdditional`).
    pub fn decode(nbt: &Compound) -> Self {
        Self {
            cooldown: numeric_int(nbt, TRANSFER_COOLDOWN).unwrap_or(DEFAULT_COOLDOWN),
            ticked_game_time: 0,
        }
    }

    /// Writes the keys this kind owns into `nbt` (`saveAdditional`, without `Items`).
    pub fn encode(&self, nbt: &mut Compound) {
        nbt.insert(TRANSFER_COOLDOWN, Tag::Int(self.cooldown));
    }
}

/// The ticker of hoppers. W0 stub: nothing (package HO).
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    let _ = (world, pos);
}
