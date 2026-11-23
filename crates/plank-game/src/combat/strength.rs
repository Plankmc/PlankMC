//! Attack strength and swings (M10 design D36, CB §1.7): the attack and swap tickers (+1 per
//! tick, players tick while frozen), the scale `clamp((ticker + 0.5) / (20 / attack_speed),
//! 0, 1)`, the reset table, and swing durations (WHACK 6, STAB 21) adjusted by haste, conduit
//! power and mining fatigue.
//!
//! W0 stub: the tickers exist; the scale is always full. CI (W4) fills it.

/// `LivingEntity.attackStrengthTicker` and the item swap ticker.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AttackStrength {
    /// `attackStrengthTicker`.
    pub ticker: i32,
}

impl AttackStrength {
    /// `getAttackStrengthScale(adjust)` with the player's `attack_speed`.
    pub fn scale(&self, attack_speed: f64, adjust: f32) -> f32 {
        let _ = (attack_speed, adjust);
        1.0
    }

    /// `resetAttackStrengthTicker`.
    pub fn reset(&mut self) {
        self.ticker = 0;
    }

    /// One tick (`attackStrengthTicker++`).
    pub fn tick(&mut self) {
        self.ticker = self.ticker.saturating_add(1);
    }
}

/// `LivingEntity.getCurrentSwingDuration` for an animation of `base` ticks with the haste,
/// conduit power and mining fatigue amplifiers (`None` without the effect).
pub fn swing_duration(
    base: i32,
    haste: Option<i32>,
    conduit_power: Option<i32>,
    mining_fatigue: Option<i32>,
) -> i32 {
    let _ = (haste, conduit_power, mining_fatigue);
    base
}
