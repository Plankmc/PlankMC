//! Raid rewards (M11e SK-W, RV): what a won raid gives its winners and the gifts a hero of
//! the village collects.
//!
//! On victory the raid's heroes get `minecraft:hero_of_the_village` for
//! [`super::raid::HERO_OF_THE_VILLAGE_DURATION`] ticks at the omen level's amplifier and gain
//! experience; RV owns the exact selection, the effect and the loot. This module holds the
//! reward hook, the record of one award, the effect instance the source creates, and the gift
//! loot tables and delay the villager gift behavior (WG) throws.
//!
//! Vanilla also awards the `raid_win` statistic and triggers the hero-of-the-village
//! advancement criterion; the application does both when it applies a hero award, so
//! this module only models the effect (the reward the game rules own).

use crate::hooks::PlayerRef;
use crate::living::effects::instance::MobEffectInstance;
use crate::loot::random::RandomSource;

use super::raid::HERO_OF_THE_VILLAGE_DURATION;

/// The hero effect's registry name.
pub const HERO_OF_THE_VILLAGE: &str = "minecraft:hero_of_the_village";

/// One hero award of a won raid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeroAward {
    /// The hero.
    pub player: PlayerRef,
    /// The omen level the effect's amplifier comes from.
    pub omen_level: i32,
}

impl HeroAward {
    /// The effect amplifier: `raidOmenLevel - 1` (the source passes it raw, so omen level 0
    /// gives -1).
    pub const fn amplifier(&self) -> i32 {
        self.omen_level - 1
    }
}

/// The effect a won raid adds to one hero (`new MobEffectInstance(HERO_OF_THE_VILLAGE, 48000,
/// raidOmenLevel - 1, false, false, true)`): hidden particles, shown icon, not ambient.
/// `None` only when the effect registry has no hero effect.
pub fn hero_effect(omen_level: i32) -> Option<MobEffectInstance> {
    let effect = u32::from(plank_data::effects::mob_effect_id(HERO_OF_THE_VILLAGE)?);
    Some(MobEffectInstance {
        effect,
        duration: HERO_OF_THE_VILLAGE_DURATION,
        amplifier: omen_level - 1,
        ambient: false,
        visible: false,
        show_icon: true,
        hidden: None,
    })
}

/// The baby villager gift table (`BuiltInLootTables.BABY_VILLAGER_GIFT`).
pub const BABY_VILLAGER_GIFT: &str = "minecraft:gameplay/hero_of_the_village/baby_gift";
/// The unemployed (and nitwit) gift table.
pub const UNEMPLOYED_GIFT: &str = "minecraft:gameplay/hero_of_the_village/unemployed_gift";
/// The shortest delay between two gifts (`MIN_TIME_BETWEEN_GIFTS`).
pub const MIN_TIME_BETWEEN_GIFTS: i32 = 600;
/// The exclusive bound of the extra gift delay (`nextInt(6001)`).
pub const GIFT_DELAY_BOUND: i32 = 6001;
/// How close the hero must be for the gift to be thrown (`THROW_GIFT_AT_DISTANCE`).
pub const THROW_GIFT_AT_DISTANCE: f64 = 5.0;
/// The ticks the villager looks at the hero before throwing (`TIME_TO_DELAY_FOR_HEAD_TO_FINISH_TURNING`).
pub const GIFT_HEAD_TURN_DELAY: i64 = 20;
/// The walk speed toward the hero (`SPEED_MODIFIER`).
pub const GIFT_SPEED: f32 = 0.5;

/// `GiveGiftToHero.getLootTableToThrow`: the baby table for a baby, else the profession's
/// table (a registry name such as `minecraft:farmer`), and the unemployed table for any other
/// profession (`None`, `minecraft:none` or the nitwit).
pub fn gift_loot_table(profession: Option<&str>, baby: bool) -> &'static str {
    if baby {
        return BABY_VILLAGER_GIFT;
    }
    match profession {
        Some("minecraft:armorer") => "minecraft:gameplay/hero_of_the_village/armorer_gift",
        Some("minecraft:butcher") => "minecraft:gameplay/hero_of_the_village/butcher_gift",
        Some("minecraft:cartographer") => {
            "minecraft:gameplay/hero_of_the_village/cartographer_gift"
        }
        Some("minecraft:cleric") => "minecraft:gameplay/hero_of_the_village/cleric_gift",
        Some("minecraft:farmer") => "minecraft:gameplay/hero_of_the_village/farmer_gift",
        Some("minecraft:fisherman") => "minecraft:gameplay/hero_of_the_village/fisherman_gift",
        Some("minecraft:fletcher") => "minecraft:gameplay/hero_of_the_village/fletcher_gift",
        Some("minecraft:leatherworker") => {
            "minecraft:gameplay/hero_of_the_village/leatherworker_gift"
        }
        Some("minecraft:librarian") => "minecraft:gameplay/hero_of_the_village/librarian_gift",
        Some("minecraft:mason") => "minecraft:gameplay/hero_of_the_village/mason_gift",
        Some("minecraft:shepherd") => "minecraft:gameplay/hero_of_the_village/shepherd_gift",
        Some("minecraft:toolsmith") => "minecraft:gameplay/hero_of_the_village/toolsmith_gift",
        Some("minecraft:weaponsmith") => "minecraft:gameplay/hero_of_the_village/weaponsmith_gift",
        _ => UNEMPLOYED_GIFT,
    }
}

/// `GiveGiftToHero.calculateTimeUntilNextGift`: `600 + nextInt(6001)` from the level random.
pub fn next_gift_delay(random: &mut dyn RandomSource) -> i32 {
    MIN_TIME_BETWEEN_GIFTS + random.next_int_bounded(GIFT_DELAY_BOUND)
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

/// The RV reward book: records each hero award and the effect it applies, in reward order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HeroRewards {
    awards: Vec<(i32, HeroAward)>,
    effects: Vec<(PlayerRef, MobEffectInstance)>,
}

impl HeroRewards {
    /// The awards, in reward order.
    pub fn awards(&self) -> &[(i32, HeroAward)] {
        &self.awards
    }

    /// The effect instances, in reward order (one per award whose effect exists).
    pub fn effects(&self) -> &[(PlayerRef, MobEffectInstance)] {
        &self.effects
    }
}

impl RaidRewardHooks for HeroRewards {
    fn rewarded(&mut self, raid: i32, award: HeroAward) {
        self.awards.push((raid, award));
        if let Some(effect) = hero_effect(award.omen_level) {
            self.effects.push((award.player, effect));
        }
    }
}

#[cfg(test)]
mod tests;
