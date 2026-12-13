//! Player experience (M10 design D15; spike S6): level, progress, total, score and the
//! enchantment seed (keys `XpLevel`, `XpP`, `XpTotal`, `XpSeed`, `Score`), the needed-points
//! ladder, the level-up sound and what `set_experience` sends.
//!
//! * [`Experience::give_points`] is `Player.giveExperiencePoints`: the score grows, the progress
//!   grows by `points / needed` (floats), the total is clamped to `0..=i32::MAX`, and the
//!   progress carries over into levels both ways ([`Experience::give_levels`]).
//! * [`Experience::give_levels`] is `giveExperienceLevels`: a saturating add; a negative level
//!   resets level, progress and total; gaining onto a multiple of 5 plays
//!   `entity.player.levelup` (volume `min(level, 30) / 30 × 0.75`) unless one played within the
//!   last 100 ticks (never in the player's first 100 ticks either: vanilla's memory starts at
//!   0). The sound waits in [`Experience::take_level_up`] for the application.
//! * [`Experience::set_points`] and [`Experience::set_levels`] are the `/experience set` forms.
//! * The player tick's `set_experience` ([`Experience::take_sync`]) goes out when the total
//!   differs from the last one sent; level changes force one (`lastSentExp = -1`), and a fresh
//!   state sends one at its first tick (S10: the join's `set_experience 0/0/0`).
//! * [`Experience::tick`] is `Player.tick`'s head: the clock the level-up sound reads and the
//!   take-XP delay (2 after each orb, counted down every tick).
//!
//! # Known differences
//!
//! * A player without a saved `XpSeed` keeps seed 0 (vanilla draws one from the player's
//!   random; the application draws it when it loads a saved player).

use plank_nbt::{Compound, Tag};

/// The keys of the player's experience.
pub const KEYS: [&str; 5] = ["XpLevel", "XpP", "XpTotal", "XpSeed", "Score"];

/// `ServerPlayer.lastSentExp`'s initial value: the first tick always sends.
const NEVER_SENT: i32 = -99_999_999;

/// `Player.takeXpDelay` after an orb is taken.
pub const TAKE_XP_DELAY: i32 = 2;

/// `Player`'s experience fields; see the module documentation.
#[derive(Debug, Clone, PartialEq)]
pub struct Experience {
    /// `experienceLevel`.
    pub level: i32,
    /// `experienceProgress`, 0–1.
    pub progress: f32,
    /// `totalExperience`.
    pub total: i32,
    /// `score`.
    pub score: i32,
    /// `enchantmentSeed`.
    pub seed: i32,
    /// `takeXpDelay`: ticks before the next orb can be taken (not saved).
    pub take_xp_delay: i32,
    /// The player's tick count as [`Experience::tick`] counts it (not saved).
    clock: i32,
    /// `lastLevelUpTime` (not saved).
    last_level_up_time: i32,
    /// `lastSentExp` (not saved).
    last_sent: i32,
    /// A level-up sound waiting to be played: its volume.
    level_up: Option<f32>,
}

impl Default for Experience {
    /// A fresh player: nothing gained, nothing sent yet.
    fn default() -> Self {
        Self {
            level: 0,
            progress: 0.0,
            total: 0,
            score: 0,
            seed: 0,
            take_xp_delay: 0,
            clock: 0,
            last_level_up_time: 0,
            last_sent: NEVER_SENT,
            level_up: None,
        }
    }
}

/// Java's `(float)` of an int.
#[allow(clippy::cast_precision_loss, reason = "Java's int to float conversion")]
const fn to_float(value: i32) -> f32 {
    value as f32
}

impl Experience {
    /// `getXpNeededForNextLevel` at `level`.
    pub const fn needed_for_next_level(level: i32) -> i32 {
        if level >= 30 {
            112 + (level - 30) * 9
        } else if level >= 15 {
            37 + (level - 15) * 5
        } else {
            7 + level * 2
        }
    }

    /// The points needed for the next level at the current level.
    pub const fn needed(&self) -> i32 {
        Self::needed_for_next_level(self.level)
    }

    /// `Player.tick`'s head: the clock advances and the take-XP delay counts down.
    pub fn tick(&mut self) {
        self.clock = self.clock.wrapping_add(1);
        if self.take_xp_delay > 0 {
            self.take_xp_delay -= 1;
        }
    }

    /// `giveExperiencePoints(points)`; see the module documentation.
    pub fn give_points(&mut self, points: i32) {
        self.score = self.score.wrapping_add(points);
        self.progress += to_float(points) / to_float(self.needed());
        self.total = self.total.saturating_add(points).max(0);
        while self.progress < 0.0 {
            let rest = self.progress * to_float(self.needed());
            if self.level > 0 {
                self.give_levels(-1);
                self.progress = 1.0 + rest / to_float(self.needed());
            } else {
                self.give_levels(-1);
                self.progress = 0.0;
            }
        }
        while self.progress >= 1.0 {
            self.progress = (self.progress - 1.0) * to_float(self.needed());
            self.give_levels(1);
            self.progress /= to_float(self.needed());
        }
    }

    /// `giveExperienceLevels(levels)` (the server player's: the next tick sends
    /// `set_experience`); see the module documentation.
    pub fn give_levels(&mut self, levels: i32) {
        self.level = self.level.saturating_add(levels);
        if self.level < 0 {
            self.level = 0;
            self.progress = 0.0;
            self.total = 0;
        }
        if levels > 0
            && self.level % 5 == 0
            && to_float(self.last_level_up_time) < to_float(self.clock) - 100.0
        {
            let volume = if self.level > 30 {
                1.0
            } else {
                to_float(self.level) / 30.0
            };
            self.level_up = Some(volume * 0.75);
            self.last_level_up_time = self.clock;
        }
        self.force_sync();
    }

    /// `onEnchantmentPerformed`: the cost in levels is spent (the experience resets when it
    /// goes below zero), the enchantment seed becomes `new_seed` and the next tick sends
    /// `set_experience`.
    pub fn on_enchantment_performed(&mut self, cost: i32, new_seed: i32) {
        self.level -= cost;
        if self.level < 0 {
            self.level = 0;
            self.progress = 0.0;
            self.total = 0;
        }
        self.seed = new_seed;
        self.force_sync();
    }

    /// `setExperiencePoints(points)`: the progress within the current level, clamped below a
    /// full level; the total is not changed.
    pub fn set_points(&mut self, points: i32) {
        let needed = to_float(self.needed());
        let most = (needed - 1.0) / needed;
        self.progress = (to_float(points) / needed).clamp(0.0, most);
        self.force_sync();
    }

    /// `setExperienceLevels(level)`.
    pub fn set_levels(&mut self, level: i32) {
        self.level = level;
        self.force_sync();
    }

    /// The points into the current level (`/experience query … points`):
    /// `floor(progress × needed)`.
    pub fn points_in_level(&self) -> i32 {
        #[allow(clippy::cast_possible_truncation, reason = "Mth.floor of a float")]
        let points = (self.progress * to_float(self.needed())).floor() as i32;
        points
    }

    /// `lastSentExp = -1`: the next tick sends `set_experience`.
    pub fn force_sync(&mut self) {
        self.last_sent = -1;
    }

    /// The player tick's `set_experience`: `(progress, level, total)` when the total differs
    /// from the last one sent (which it then becomes).
    pub fn take_sync(&mut self) -> Option<(f32, i32, i32)> {
        if self.total == self.last_sent {
            return None;
        }
        self.last_sent = self.total;
        Some((self.progress, self.level, self.total))
    }

    /// The level-up sound waiting to be played (its volume), taken.
    pub fn take_level_up(&mut self) -> Option<f32> {
        self.level_up.take()
    }

    /// Reads the keys (absent ones are 0, like vanilla's reader).
    pub fn from_nbt(nbt: &Compound) -> Self {
        Self {
            progress: nbt.float("XpP").unwrap_or(0.0),
            level: nbt.int("XpLevel").unwrap_or(0),
            total: nbt.int("XpTotal").unwrap_or(0),
            seed: nbt.int("XpSeed").unwrap_or(0),
            score: nbt.int("Score").unwrap_or(0),
            ..Self::default()
        }
    }

    /// Writes the keys in vanilla's order (`XpP`, `XpLevel`, `XpTotal`, `XpSeed`, `Score`).
    pub fn write_nbt(&self, out: &mut Compound) {
        out.insert("XpP", Tag::Float(self.progress));
        out.insert("XpLevel", Tag::Int(self.level));
        out.insert("XpTotal", Tag::Int(self.total));
        out.insert("XpSeed", Tag::Int(self.seed));
        out.insert("Score", Tag::Int(self.score));
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::float_cmp, reason = "exact values")]

    use super::*;

    #[test]
    fn level_ladder_and_levelup_sound() {
        let mut xp = Experience::default();
        assert_eq!(Experience::needed_for_next_level(0), 7);
        assert_eq!(Experience::needed_for_next_level(15), 37);
        assert_eq!(Experience::needed_for_next_level(30), 112);
        // S6: n/7 at level 0, level 1 at 7, level 2 at 16.
        xp.give_points(1);
        assert_eq!((xp.level, xp.progress, xp.total), (0, 0.142_857_15, 1));
        for _ in 0..6 {
            xp.give_points(1);
        }
        assert_eq!((xp.level, xp.total), (1, 7));
        assert!(xp.progress.abs() < 1e-6, "{}", xp.progress);
        for _ in 0..9 {
            xp.give_points(1);
        }
        assert_eq!((xp.level, xp.total, xp.score), (2, 16, 16));
        // Level 5 inside the first 100 ticks: no sound (the memory starts at 0).
        xp.give_levels(3);
        assert_eq!(xp.level, 5);
        assert_eq!(xp.take_level_up(), None);
        for _ in 0..101 {
            xp.tick();
        }
        xp.give_levels(5);
        assert_eq!(xp.take_level_up(), Some(10.0 / 30.0 * 0.75));
        // At most one every 100 ticks; not a multiple of 5: nothing.
        xp.give_levels(5);
        assert_eq!(xp.take_level_up(), None);
        for _ in 0..101 {
            xp.tick();
        }
        xp.give_levels(1);
        assert_eq!(xp.take_level_up(), None);
        xp.give_levels(19);
        assert_eq!((xp.level, xp.take_level_up()), (35, Some(0.75)));
        // Points carry over several levels at once, and back down.
        let mut xp = Experience::default();
        xp.give_points(30);
        assert_eq!(xp.level, 3);
        assert!((xp.progress - 3.0 / 13.0).abs() < 1e-5, "{}", xp.progress);
        xp.give_points(-8);
        assert_eq!((xp.level, xp.total), (2, 22));
        assert!((xp.progress - 6.0 / 11.0).abs() < 1e-5, "{}", xp.progress);
        // Below zero: level, progress and total reset.
        let mut xp = Experience::default();
        xp.give_points(3);
        xp.give_levels(-1);
        assert_eq!((xp.level, xp.progress, xp.total), (0, 0.0, 0));
    }

    #[test]
    fn set_experience_on_change() {
        let mut xp = Experience::default();
        // The first tick sends (S10: the join's 0/0/0), then only changes of the total.
        assert_eq!(xp.take_sync(), Some((0.0, 0, 0)));
        assert_eq!(xp.take_sync(), None);
        xp.give_points(1);
        assert_eq!(xp.take_sync(), Some((1.0 / 7.0, 0, 1)));
        assert_eq!(xp.take_sync(), None);
        // A level change forces one even when the total stays.
        xp.set_levels(4);
        assert_eq!(xp.take_sync(), Some((1.0 / 7.0, 4, 1)));
        xp.set_points(3);
        assert_eq!(xp.take_sync(), Some((3.0 / 15.0, 4, 1)));
        // Points are clamped below a full level.
        xp.set_points(100);
        assert_eq!(xp.progress, 14.0 / 15.0);
        assert_eq!(xp.points_in_level(), 14);
    }

    #[test]
    fn take_xp_delay_counts_down() {
        let mut xp = Experience {
            take_xp_delay: TAKE_XP_DELAY,
            ..Experience::default()
        };
        xp.tick();
        assert_eq!(xp.take_xp_delay, 1);
        xp.tick();
        xp.tick();
        assert_eq!(xp.take_xp_delay, 0);
    }

    #[test]
    fn keys_round_trip_in_vanilla_order() {
        let mut nbt = Compound::new();
        nbt.insert("XpP", Tag::Float(0.5));
        nbt.insert("XpLevel", Tag::Int(3));
        nbt.insert("XpTotal", Tag::Int(30));
        nbt.insert("XpSeed", Tag::Int(-77));
        nbt.insert("Score", Tag::Int(31));
        let xp = Experience::from_nbt(&nbt);
        assert_eq!(
            (xp.level, xp.progress, xp.total, xp.seed, xp.score),
            (3, 0.5, 30, -77, 31)
        );
        let mut out = Compound::new();
        xp.write_nbt(&mut out);
        let keys: Vec<&str> = out.iter().map(|(k, _)| k).collect();
        assert_eq!(keys, ["XpP", "XpLevel", "XpTotal", "XpSeed", "Score"]);
        assert_eq!(out, nbt);
    }
}
