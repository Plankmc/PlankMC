//! Player experience (M10 design D15): level, progress, total, score and the enchantment seed
//! (keys `XpLevel`, `XpP`, `XpTotal`, `XpSeed`, `Score`), the needed-points ladder, the
//! level-up sound every fifth level (at most every 100 ticks) and `set_experience` when the
//! total changed.
//!
//! W0 stub: the fields and the stub codec. XP (W3) fills the rules.

use plank_nbt::Compound;

use super::RawKeys;

/// The keys of the player's experience.
pub const KEYS: [&str; 5] = ["XpLevel", "XpP", "XpTotal", "XpSeed", "Score"];

/// `Player`'s experience fields.
#[derive(Debug, Clone, Default, PartialEq)]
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
    raw: RawKeys,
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

    /// `giveExperiencePoints(points)`.
    pub fn give_points(&mut self, points: i32) {
        let _ = points;
    }

    /// Reads the keys (stub: kept as loaded).
    pub fn from_nbt(nbt: &Compound) -> Self {
        Self {
            raw: RawKeys::read(nbt, &KEYS),
            ..Self::default()
        }
    }

    /// Writes the keys (stub: as loaded).
    pub fn write_nbt(&self, out: &mut Compound) {
        self.raw.write(out);
    }
}
