//! `ZombieVillager`'s cure (M11e ZC): the saved conversion fields.
//!
//! A zombie villager with weakness fed a golden apple starts converting: after a delay
//! between [`VILLAGER_CONVERSION_WAIT_MIN`] and [`VILLAGER_CONVERSION_WAIT_MAX`] ticks
//! (shortened near iron bars and beds) it turns into a villager, keeping its villager data,
//! offers, gossip and experience. `ConversionPlayer` is the UUID of the player who started
//! it. ZC fills the conversion in this module.
use plank_nbt::{Compound, Tag};

/// `ZombieVillager.VILLAGER_CONVERSION_WAIT_MIN`.
pub const VILLAGER_CONVERSION_WAIT_MIN: i32 = 3600;
/// `ZombieVillager.VILLAGER_CONVERSION_WAIT_MAX`.
pub const VILLAGER_CONVERSION_WAIT_MAX: i32 = 6000;

/// The cure's saved fields of a zombie villager.
#[derive(Debug, Clone, PartialEq)]
pub struct CureState {
    /// `villagerConversionTime` (`ConversionTime`); -1 when not converting.
    pub conversion_time: i32,
    /// `conversionStarter` (`ConversionPlayer`), kept as the stored tag.
    pub conversion_player: Option<Tag>,
}

impl Default for CureState {
    fn default() -> Self {
        Self {
            conversion_time: -1,
            conversion_player: None,
        }
    }
}

impl CureState {
    /// Whether it is converting (`DATA_CONVERTING_ID`).
    pub const fn converting(&self) -> bool {
        self.conversion_time != -1
    }

    /// `readAdditionalSaveData`'s conversion keys: the starter is read only while converting.
    pub fn load(&mut self, nbt: &Compound) {
        self.conversion_time = nbt.int("ConversionTime").unwrap_or(-1);
        self.conversion_player = if self.conversion_time == -1 {
            None
        } else {
            nbt.get("ConversionPlayer").cloned()
        };
    }

    /// `addAdditionalSaveData`'s conversion keys: the time is always written (-1 when not
    /// converting), the starter only when known.
    pub fn save(&self, out: &mut Compound) {
        out.insert("ConversionTime", self.conversion_time);
        if let Some(player) = &self.conversion_player {
            out.insert("ConversionPlayer", player.clone());
        }
    }
}
