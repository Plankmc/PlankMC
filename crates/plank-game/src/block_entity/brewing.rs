//! Brewing stands (M9b design D23, D28; structs and codecs package BE, the tick package BR):
//! the live state (`BrewTime`, `Fuel`, `total_brew_time`, `total_fuel`, `speed_multiplier`),
//! the menu's data slots and the ticker of GR §1.12.
//!
//! # Keys and types (spike S4)
//!
//! `BrewTime`, `Fuel`, `total_brew_time` and `total_fuel` are Int, `speed_multiplier` a Float.
//! A fresh stand writes 0 for every count (its fields start at 0); a compound without the two
//! totals loads them as 400 and 20 (`loadAdditional`'s defaults). The reagent a running brew
//! started with is not saved: loading a stand with a brew time takes the item in slot 3.
//!
//! The slots (`Items`) belong to the store's container part; a brewing stand's `setItem` is
//! the base container's (one `setChanged`), so it is lent as plain contents. The slot rules
//! hoppers and menus obey are in `container::faces`.
//!
//! The ticker is a W0 stub (package BR).

use plank_items::ItemId;
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use super::{numeric_float, numeric_int};
use crate::world::BlockWorld;

/// Number of slots: 0–2 bottles, 3 reagent, 4 fuel.
pub const SLOTS: usize = 5;
/// The reagent slot.
pub const REAGENT_SLOT: usize = 3;
/// The fuel slot.
pub const FUEL_SLOT: usize = 4;

/// `BrewTime`.
pub const BREW_TIME: &str = "BrewTime";
/// `Fuel`.
pub const FUEL: &str = "Fuel";
/// `total_brew_time`.
pub const TOTAL_BREW_TIME: &str = "total_brew_time";
/// `total_fuel`.
pub const TOTAL_FUEL: &str = "total_fuel";
/// `speed_multiplier`.
pub const SPEED_MULTIPLIER: &str = "speed_multiplier";
/// `total_brew_time` of a compound that lacks it.
pub const LOADED_TOTAL_BREW_TIME: i32 = 400;
/// `total_fuel` of a compound that lacks it.
pub const LOADED_TOTAL_FUEL: i32 = 20;

/// A brewing stand's own live keys (the store's [`super::LiveState::Brewing`] keeps them
/// beside the five slots).
#[derive(Debug, Clone, PartialEq)]
pub struct BrewingLive {
    /// `BrewTime`: ticks left of the running brew (0 when none).
    pub brew_time: i32,
    /// `Fuel`: uses left.
    pub fuel: i32,
    /// `total_brew_time`.
    pub total_brew_time: i32,
    /// `total_fuel`.
    pub total_fuel: i32,
    /// `speed_multiplier` (the last fuel's).
    pub speed_multiplier: f32,
    /// The reagent the running brew started with (`ingredient`, not saved).
    pub ingredient: Option<ItemId>,
}

impl Default for BrewingLive {
    /// A fresh brewing stand: every count 0, speed 1.
    fn default() -> Self {
        Self {
            brew_time: 0,
            fuel: 0,
            total_brew_time: 0,
            total_fuel: 0,
            speed_multiplier: 1.0,
            ingredient: None,
        }
    }
}

impl BrewingLive {
    /// Decodes the keys this kind owns from a block entity's NBT (`loadAdditional`): numeric
    /// tags of any type are read like vanilla's `getIntOr`; a missing total is 400 (brew) or
    /// 20 (fuel). The running brew's reagent is set by the store from slot 3.
    pub fn decode(nbt: &Compound) -> Self {
        Self {
            brew_time: numeric_int(nbt, BREW_TIME).unwrap_or(0),
            fuel: numeric_int(nbt, FUEL).unwrap_or(0),
            total_brew_time: numeric_int(nbt, TOTAL_BREW_TIME).unwrap_or(LOADED_TOTAL_BREW_TIME),
            total_fuel: numeric_int(nbt, TOTAL_FUEL).unwrap_or(LOADED_TOTAL_FUEL),
            speed_multiplier: numeric_float(nbt, SPEED_MULTIPLIER).unwrap_or(1.0),
            ingredient: None,
        }
    }

    /// Writes the keys this kind owns into `nbt` (`saveAdditional`, without `Items`).
    pub fn encode(&self, nbt: &mut Compound) {
        nbt.insert(BREW_TIME, Tag::Int(self.brew_time));
        nbt.insert(TOTAL_BREW_TIME, Tag::Int(self.total_brew_time));
        nbt.insert(FUEL, Tag::Int(self.fuel));
        nbt.insert(TOTAL_FUEL, Tag::Int(self.total_fuel));
        nbt.insert(SPEED_MULTIPLIER, Tag::Float(self.speed_multiplier));
    }

    /// The menu's data slots (`dataAccess`): 0 brew time, 1 fuel, 2 total brew time, 3 total
    /// fuel (spike S4).
    pub const fn data_slots(&self) -> [i32; 4] {
        [
            self.brew_time,
            self.fuel,
            self.total_brew_time,
            self.total_fuel,
        ]
    }
}

/// The ticker of brewing stands. W0 stub: nothing (package BR).
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    let _ = (world, pos);
}
