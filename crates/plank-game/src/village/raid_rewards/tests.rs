//! The RV reward tests: the hero effect, the gift tables and delay, and the reward book.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test data")]

use super::{
    HeroAward, HeroRewards, NoRaidRewards, RaidRewardHooks, UNEMPLOYED_GIFT, gift_loot_table,
    hero_effect, next_gift_delay,
};
use crate::hooks::PlayerRef;
use crate::loot::random::{LegacyRandom, RandomSource};

fn player(entity: i32) -> PlayerRef {
    PlayerRef {
        entity_id: entity,
        uuid: u128::from(entity.cast_unsigned()),
    }
}

#[test]
fn m11e_rv_hero_effect_matches_the_source() {
    let effect = hero_effect(3).expect("the hero effect is registered");
    assert_eq!(
        effect.effect,
        u32::from(plank_data::effects::mob_effect_id("minecraft:hero_of_the_village").unwrap())
    );
    assert_eq!(effect.duration, 48_000);
    assert_eq!(effect.amplifier, 2);
    assert!(!effect.ambient);
    assert!(!effect.visible, "the source passes visible=false");
    assert!(effect.show_icon, "the source passes showIcon=true");
    assert!(effect.hidden.is_none());
}

#[test]
fn m11e_rv_hero_award_amplifier_is_the_omen_level_minus_one() {
    let award = |omen_level| HeroAward {
        player: player(1),
        omen_level,
    };
    assert_eq!(award(5).amplifier(), 4);
    assert_eq!(award(1).amplifier(), 0);
    // The source passes the raw level - 1, so no clamp.
    assert_eq!(award(0).amplifier(), -1);
}

#[test]
fn m11e_rv_hero_rewards_record_awards_and_effects() {
    let mut rewards = HeroRewards::default();
    let first = HeroAward {
        player: player(1),
        omen_level: 4,
    };
    let second = HeroAward {
        player: player(2),
        omen_level: 2,
    };
    assert!(rewards.can_reward(1, first.player));
    rewards.rewarded(1, first);
    rewards.rewarded(1, second);
    assert_eq!(rewards.awards().to_vec(), vec![(1, first), (1, second)]);
    let effects = rewards.effects();
    assert_eq!(effects.len(), 2);
    assert_eq!(effects[0].0, first.player);
    assert_eq!(effects[0].1.amplifier, 3);
    assert_eq!(effects[1].0, second.player);
    assert_eq!(effects[1].1.amplifier, 1);
}

#[test]
fn m11e_rv_neutral_rewards_allow_and_ignore() {
    let mut neutral = NoRaidRewards;
    let award = HeroAward {
        player: player(7),
        omen_level: 5,
    };
    assert!(neutral.can_reward(1, award.player));
    neutral.rewarded(1, award);
}

#[test]
fn m11e_rv_gift_loot_tables() {
    assert_eq!(
        gift_loot_table(Some("minecraft:farmer"), false),
        "minecraft:gameplay/hero_of_the_village/farmer_gift"
    );
    assert_eq!(
        gift_loot_table(Some("minecraft:weaponsmith"), false),
        "minecraft:gameplay/hero_of_the_village/weaponsmith_gift"
    );
    // A baby always throws the baby gift, whatever its profession.
    assert_eq!(
        gift_loot_table(Some("minecraft:farmer"), true),
        "minecraft:gameplay/hero_of_the_village/baby_gift"
    );
    assert_eq!(
        gift_loot_table(None, false),
        "minecraft:gameplay/hero_of_the_village/unemployed_gift"
    );
    assert_eq!(
        gift_loot_table(Some("minecraft:none"), false),
        UNEMPLOYED_GIFT
    );
    assert_eq!(
        gift_loot_table(Some("minecraft:nitwit"), false),
        UNEMPLOYED_GIFT
    );
    assert_eq!(
        gift_loot_table(Some("minecraft:missing"), false),
        UNEMPLOYED_GIFT
    );
}

/// A random that records the bound of the one bounded draw and returns a fixed value.
struct BoundedRandom {
    inner: LegacyRandom,
    bound: Option<i32>,
    value: i32,
}

impl RandomSource for BoundedRandom {
    fn next_long(&mut self) -> i64 {
        self.inner.next_long()
    }

    fn next_int(&mut self) -> i32 {
        self.inner.next_int()
    }

    fn next_int_bounded(&mut self, bound: i32) -> i32 {
        self.bound = Some(bound);
        self.value
    }

    fn next_float(&mut self) -> f32 {
        self.inner.next_float()
    }

    fn next_double(&mut self) -> f64 {
        self.inner.next_double()
    }
}

#[test]
fn m11e_rv_next_gift_delay() {
    let mut random = BoundedRandom {
        inner: LegacyRandom::new(0),
        bound: None,
        value: 6000,
    };
    assert_eq!(next_gift_delay(&mut random), 6600);
    assert_eq!(random.bound, Some(6001));
    let mut random = BoundedRandom {
        inner: LegacyRandom::new(0),
        bound: None,
        value: 0,
    };
    assert_eq!(next_gift_delay(&mut random), 600);
}
