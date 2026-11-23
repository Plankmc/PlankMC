//! The combat tracker (M10 design D22, D31): the damage entries of the current fight, the
//! 100/300-tick reset, Paper's 10240-entry cap (`max-tracking-combat-entries`), and what the
//! death message reads ([`super::death_message`]).
//!
//! W0 stub: entries are recorded; nothing resets. LS (W2) fills it.

use super::damage::DamageSource;

/// Paper's `max-tracking-combat-entries` default (D2).
pub const MAX_ENTRIES: usize = 10240;

/// One recorded hit (`CombatEntry`).
#[derive(Debug, Clone, PartialEq)]
pub struct CombatEntry {
    /// The source.
    pub source: DamageSource,
    /// The damage.
    pub damage: f32,
    /// The fall distance at the time (the fall variants of the message).
    pub fall_distance: f64,
}

/// `CombatTracker`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CombatTracker {
    /// The entries of the current fight, oldest first.
    pub entries: Vec<CombatEntry>,
    /// `inCombat`.
    pub in_combat: bool,
    /// `takingDamage`.
    pub taking_damage: bool,
    /// The game time of the last hit.
    pub last_damage_time: i64,
}

impl CombatTracker {
    /// `recordDamage`.
    pub fn record(&mut self, entry: CombatEntry, game_time: i64) {
        if self.entries.len() < MAX_ENTRIES {
            self.entries.push(entry);
        }
        self.last_damage_time = game_time;
        self.taking_damage = true;
    }

    /// `recheckStatus`: the 100/300-tick reset (run every 20 ticks and on death).
    pub fn recheck_status(&mut self, game_time: i64) {
        let _ = game_time;
    }
}
