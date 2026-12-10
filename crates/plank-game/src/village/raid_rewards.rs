//! Raid rewards (M11e SK-W): what a won raid gives its winners.
//!
//! On victory the raid's heroes get `minecraft:hero_of_the_village` for
//! [`super::raid::HERO_OF_THE_VILLAGE_DURATION`] ticks at the omen level's amplifier and gain
//! experience; RV owns the exact selection, the effect and the loot. This module holds the
//! neutral hook and the record of one award.

use crate::hooks::PlayerRef;

/// One hero award of a won raid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeroAward {
    /// The hero.
    pub player: PlayerRef,
    /// The omen level the effect's amplifier comes from.
    pub omen_level: i32,
}

/// What the raid code reports when it rewards a won raid (M11e SK-W). The neutral
/// implementation does nothing; RV implements the awards.
pub trait RaidRewardHooks {
    /// Whether `player` may be rewarded for `raid` (Paper has no event for this; the source
    /// only rewards eligible online players).
    fn can_reward(&mut self, raid: i32, player: PlayerRef) -> bool {
        let _ = (raid, player);
        true
    }

    /// `player` was made a hero of `raid`.
    fn rewarded(&mut self, raid: i32, award: HeroAward) {
        let _ = (raid, award);
    }
}

/// The neutral reward hooks: every reward is allowed and nothing is reported.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoRaidRewards;

impl RaidRewardHooks for NoRaidRewards {}
