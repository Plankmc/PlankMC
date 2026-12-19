//! Attack strength and swings (M10 design D36, CB §1.7): the attack and swap tickers (+1 per
//! tick, players tick while frozen), the scale `clamp((ticker + 0.5) / (20 / attack_speed),
//! 0, 1)`, the reset table, and swing durations (WHACK 6, STAB 21) adjusted by haste, conduit
//! power and mining fatigue.
//!
//! # The reset table (CB §1.7, S17)
//!
//! | Event | Attack ticker | Swap ticker |
//! |---|---|---|
//! | `punch` (even when no swing starts) | reset | reset |
//! | an attack performed (`onAttack`) | reset | kept |
//! | a successful interaction whose swing starts | reset | reset |
//! | a drop from the hand (Q, ctrl-Q) | reset | reset |
//! | the main hand holds a different item (not just other components) | reset | reset |
//!
//! Paper applies the last two at packet time (S17: a hotbar change in the same write as an
//! attack already deals the new item's zero-strength damage; two ticks later the ticker is 2).
//!
//! # Precision
//!
//! `getCurrentItemAttackStrengthDelay` is `20 / attack_speed` computed in doubles and narrowed
//! to a float; the scale is a float. A sword's `attack_speed` is 4 plus the float −2.4 widened
//! (1.5999999046325684), so its delay is the float just above 12.5 and twelve ticks after a
//! punch leave a scale a hair below 1 (S17: 13.000001 health, not 13.0).

use plank_items::ItemStack;
use plank_items::components::records::SwingAnimation;
use plank_items::components::scalar::SwingType;
use plank_items::components::{ComponentType, ComponentValue};

/// `SwingAnimation.DEFAULT`'s duration: WHACK for 6 ticks.
pub const DEFAULT_SWING_DURATION: i32 = 6;

/// `Player.cannotAttackWithItem`'s look-ahead in the `attack` handler (5 ticks).
pub const ATTACK_TICKS_AHEAD: i32 = 5;

/// `LivingEntity.attackStrengthTicker` and the item swap ticker (`itemSwapTicker`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AttackStrength {
    /// `attackStrengthTicker`.
    pub ticker: i32,
    /// `itemSwapTicker` (read by M10b's kinetic weapons).
    pub swap_ticker: i32,
}

/// What resets the tickers (see the module documentation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrengthEvent {
    /// `handlePunch`, whether or not a swing starts.
    Punch,
    /// `Player.onAttack` (inside `Player.attack`).
    Attack,
    /// `swingAndResetAttackStrength` of a successful interaction whose swing started.
    InteractionSwing,
    /// `ServerPlayer.drop(all)`: a drop from the hand.
    Drop,
    /// The main hand holds a different item (`detectEquipmentUpdates`).
    MainHandItemChanged,
}

impl AttackStrength {
    /// `getCurrentItemAttackStrengthDelay`: `20 / attack_speed` narrowed to a float.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla narrows the double to a float"
    )]
    pub fn delay(attack_speed: f64) -> f32 {
        (1.0 / attack_speed * 20.0) as f32
    }

    /// `getAttackStrengthScale(adjust)` with the player's `attack_speed`.
    #[allow(clippy::cast_precision_loss, reason = "vanilla's int to float")]
    pub fn scale(&self, attack_speed: f64, adjust: f32) -> f32 {
        ((self.ticker as f32 + adjust) / Self::delay(attack_speed)).clamp(0.0, 1.0)
    }

    /// `Player.cannotAttackWithItem(stack, ticksAhead)`: only an item with a positive
    /// `minimum_attack_charge` can fail, when `(ticker + ticks_ahead) / delay` is below it.
    #[allow(clippy::cast_precision_loss, reason = "vanilla's int to float")]
    pub fn cannot_attack_with(
        &self,
        attack_speed: f64,
        minimum_charge: f32,
        ticks_ahead: i32,
    ) -> bool {
        let charge = self.ticker.saturating_add(ticks_ahead) as f32 / Self::delay(attack_speed);
        minimum_charge > 0.0 && charge < minimum_charge
    }

    /// `resetAttackStrengthTicker`: both tickers.
    pub fn reset(&mut self) {
        self.ticker = 0;
        self.swap_ticker = 0;
    }

    /// Applies one row of the reset table.
    pub fn on(&mut self, event: StrengthEvent) {
        match event {
            StrengthEvent::Attack => self.ticker = 0,
            StrengthEvent::Punch
            | StrengthEvent::InteractionSwing
            | StrengthEvent::Drop
            | StrengthEvent::MainHandItemChanged => self.reset(),
        }
    }

    /// One player tick (`attackStrengthTicker++`, `itemSwapTicker++`).
    pub fn tick(&mut self) {
        self.ticker = self.ticker.saturating_add(1);
        self.swap_ticker = self.swap_ticker.saturating_add(1);
    }
}

/// Whether a main hand that held `old` and now holds `new` resets the tickers: a different
/// item does, the same item with other components (damage, a name) or count does not (S17).
pub fn main_hand_item_changed(old: &ItemStack, new: &ItemStack) -> bool {
    !old.is_same_item(new)
}

/// The stack's `minimum_attack_charge` (0 without one).
pub fn minimum_attack_charge(stack: &ItemStack) -> f32 {
    match stack.get(ComponentType::MINIMUM_ATTACK_CHARGE) {
        Some(ComponentValue::Float(charge)) => *charge,
        _ => 0.0,
    }
}

/// Whether the stack is a `piercing_weapon` (spears attack through STAB, M10b): an `attack`
/// with one held does nothing.
pub fn is_piercing_weapon(stack: &ItemStack) -> bool {
    stack.has(ComponentType::PIERCING_WEAPON)
}

/// Which of the item's swing animations a swing uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwingUse {
    /// `attack_animation` (a punch, a spear jab).
    Attack,
    /// `interact_animation` (a successful interaction, a drop).
    Interact,
}

/// A swing as the viewers see it: the `swing_animation` type id and the duration in ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Swing {
    /// `SwingAnimationType` wire id (0 none, 1 whack, 2 stab).
    pub kind: i32,
    /// Duration in ticks, effects applied.
    pub duration: i32,
}

/// The stack's swing animation for `usage` (WHACK for 6 ticks without the component).
pub fn swing_animation(stack: &ItemStack, usage: SwingUse) -> SwingAnimation {
    let ty = match usage {
        SwingUse::Attack => ComponentType::ATTACK_ANIMATION,
        SwingUse::Interact => ComponentType::INTERACT_ANIMATION,
    };
    match stack.get(ty) {
        Some(ComponentValue::Swing(animation)) => animation.clone(),
        _ => SwingAnimation {
            kind: SwingType::Whack,
            duration: DEFAULT_SWING_DURATION,
        },
    }
}

/// The swing of `stack` for `usage` with the swinging entity's haste, conduit power and
/// mining fatigue amplifiers (`None` without the effect).
pub fn swing_of(
    stack: &ItemStack,
    usage: SwingUse,
    haste: Option<i32>,
    conduit_power: Option<i32>,
    mining_fatigue: Option<i32>,
) -> Swing {
    let animation = swing_animation(stack, usage);
    Swing {
        kind: SwingType::TABLE.ids[animation.kind as usize],
        duration: swing_duration(animation.duration, haste, conduit_power, mining_fatigue),
    }
}

/// `LivingEntity.getCurrentSwingDuration` for an animation of `base` ticks with the haste,
/// conduit power and mining fatigue amplifiers (`None` without the effect): haste or conduit
/// power (the larger amplifier) shorten it by `1 + amplifier`; otherwise mining fatigue
/// lengthens it by `2 × (1 + amplifier)`.
pub fn swing_duration(
    base: i32,
    haste: Option<i32>,
    conduit_power: Option<i32>,
    mining_fatigue: Option<i32>,
) -> i32 {
    if let Some(amplifier) = haste.max(conduit_power) {
        base - (1 + amplifier)
    } else if let Some(amplifier) = mining_fatigue {
        base + (1 + amplifier) * 2
    } else {
        base
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::float_cmp,
        clippy::unwrap_used,
        reason = "exact values in tests"
    )]

    use plank_items::ItemId;

    use super::*;

    /// A sword's `attack_speed`: 4 plus the float −2.4 widened (S19).
    const SWORD_SPEED: f64 = 4.0 + (-2.4_f32) as f64;

    fn stack(name: &str) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemStack::of(ItemId::from_name(name).unwrap(), 1)
    }

    /// The fist's damage 1 or a diamond sword's 7, scaled like `Player.attack` (S16, S17).
    fn damage(base: f32, scale: f32) -> f32 {
        base * (0.2 + scale * scale * 0.8)
    }

    #[test]
    fn strength_scale_table() {
        // S17: punch, then attack k ticks later with a diamond sword (7): the victim's health.
        let health = [
            18.59104, 18.51936, 18.376, 18.16096, 17.87424, 17.51584, 17.08576, 16.584, 16.010_561,
            15.36544, 14.648_641, 13.860_161, 13.000_001, 13.0,
        ];
        let mut strength = AttackStrength {
            ticker: 40,
            swap_ticker: 40,
        };
        strength.on(StrengthEvent::Punch);
        for (k, expected) in health.iter().enumerate() {
            let scale = strength.scale(SWORD_SPEED, 0.5);
            assert_eq!(20.0 - damage(7.0, scale), *expected, "k = {k}");
            strength.tick();
        }
        assert_eq!(AttackStrength::delay(4.0), 5.0);
        assert!(AttackStrength::delay(SWORD_SPEED) > 12.5);
        // The fist at full strength and at zero (S16: 1.0 and 0.208).
        let fist = AttackStrength {
            ticker: 5,
            swap_ticker: 5,
        };
        assert_eq!(damage(1.0, fist.scale(4.0, 0.5)), 1.0);
        assert_eq!(
            damage(1.0, AttackStrength::default().scale(4.0, 0.5)),
            0.208
        );
        // An iron sword (6) two ticks after a reset (S17: 18.608).
        let two = AttackStrength {
            ticker: 2,
            swap_ticker: 2,
        };
        assert_eq!(20.0 - damage(6.0, two.scale(SWORD_SPEED, 0.5)), 18.608);
        // Clamped to [0, 1].
        let long = AttackStrength {
            ticker: 1000,
            swap_ticker: 0,
        };
        assert_eq!(long.scale(SWORD_SPEED, 0.5), 1.0);
        let negative = AttackStrength {
            ticker: -3,
            swap_ticker: 0,
        };
        assert_eq!(negative.scale(4.0, 0.5), 0.0);
    }

    #[test]
    fn reset_rules_table() {
        let charged = AttackStrength {
            ticker: 9,
            swap_ticker: 7,
        };
        let rows = [
            (StrengthEvent::Punch, (0, 0)),
            (StrengthEvent::Attack, (0, 7)),
            (StrengthEvent::InteractionSwing, (0, 0)),
            (StrengthEvent::Drop, (0, 0)),
            (StrengthEvent::MainHandItemChanged, (0, 0)),
        ];
        for (event, (ticker, swap)) in rows {
            let mut strength = charged;
            strength.on(event);
            assert_eq!(
                (strength.ticker, strength.swap_ticker),
                (ticker, swap),
                "{event:?}"
            );
        }
        let mut strength = AttackStrength::default();
        strength.tick();
        strength.tick();
        assert_eq!((strength.ticker, strength.swap_ticker), (2, 2));
        strength.reset();
        assert_eq!(strength, AttackStrength::default());
    }

    #[test]
    fn different_item_resets_same_item_not() {
        let sword = stack("minecraft:diamond_sword");
        let mut damaged = sword.clone();
        damaged.set(ComponentType::DAMAGE, ComponentValue::Int(100));
        assert!(!main_hand_item_changed(&sword, &damaged));
        assert!(main_hand_item_changed(
            &sword,
            &stack("minecraft:iron_sword")
        ));
        assert!(main_hand_item_changed(&sword, &ItemStack::EMPTY));
        assert!(!main_hand_item_changed(
            &ItemStack::EMPTY,
            &ItemStack::EMPTY
        ));
        let mut more = stack("minecraft:stone");
        more.set_count(5);
        assert!(!main_hand_item_changed(&stack("minecraft:stone"), &more));
    }

    #[test]
    fn minimum_attack_charge() {
        let mut stick = stack("minecraft:stick");
        assert_eq!(super::minimum_attack_charge(&stick), 0.0);
        // Without the component nothing ever fails.
        assert!(!AttackStrength::default().cannot_attack_with(4.0, 0.0, ATTACK_TICKS_AHEAD));
        stick.set(
            ComponentType::MINIMUM_ATTACK_CHARGE,
            ComponentValue::Float(0.5),
        );
        let charge = super::minimum_attack_charge(&stick);
        assert_eq!(charge, 0.5);
        // Delay 12.5 (a sword's speed): (ticker + 5) / 12.5 < 0.5 fails while ticker ≤ 1.
        for (ticker, fails) in [(0, true), (1, true), (2, false), (10, false)] {
            let strength = AttackStrength {
                ticker,
                swap_ticker: 0,
            };
            assert_eq!(
                strength.cannot_attack_with(SWORD_SPEED, charge, ATTACK_TICKS_AHEAD),
                fails,
                "ticker {ticker}"
            );
        }
    }

    #[test]
    fn piercing_weapon_and_spear_animation() {
        plank_mojang::testing::install_registries().expect("official server jar");
        assert!(!is_piercing_weapon(&stack("minecraft:diamond_sword")));
        let spear = stack("minecraft:diamond_spear");
        assert!(is_piercing_weapon(&spear));
        assert_eq!(
            swing_of(&spear, SwingUse::Attack, None, None, None).kind,
            2,
            "a spear jabs (STAB)"
        );
    }

    #[test]
    fn swing_animation_and_effect_durations() {
        // The default animation: WHACK for 6 ticks.
        let fist = swing_of(&ItemStack::EMPTY, SwingUse::Attack, None, None, None);
        assert_eq!(
            fist,
            Swing {
                kind: 1,
                duration: 6
            }
        );
        let sword = swing_of(
            &stack("minecraft:diamond_sword"),
            SwingUse::Interact,
            None,
            None,
            None,
        );
        assert_eq!(
            sword,
            Swing {
                kind: 1,
                duration: 6
            }
        );
        // A component's animation and duration.
        let mut stab = stack("minecraft:stick");
        stab.set(
            ComponentType::ATTACK_ANIMATION,
            ComponentValue::Swing(SwingAnimation {
                kind: SwingType::Stab,
                duration: 21,
            }),
        );
        assert_eq!(
            swing_of(&stab, SwingUse::Attack, None, None, None),
            Swing {
                kind: 2,
                duration: 21
            }
        );
        // The interact animation is another component.
        assert_eq!(
            swing_of(&stab, SwingUse::Interact, None, None, None).kind,
            1
        );
        // Haste and conduit power: −(1 + the larger amplifier); fatigue: +2(1 + amplifier);
        // haste wins over fatigue.
        assert_eq!(swing_duration(6, Some(0), None, None), 5);
        assert_eq!(swing_duration(6, Some(1), Some(2), None), 3);
        assert_eq!(swing_duration(6, None, Some(0), None), 5);
        assert_eq!(swing_duration(6, None, None, Some(0)), 8);
        assert_eq!(swing_duration(6, None, None, Some(2)), 12);
        assert_eq!(swing_duration(6, Some(0), None, Some(2)), 5);
        assert_eq!(swing_duration(21, None, None, None), 21);
        assert_eq!(
            swing_of(&stab, SwingUse::Attack, None, None, Some(0)).duration,
            23
        );
    }
}
