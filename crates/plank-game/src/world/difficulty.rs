//! Local difficulty (M11a design D9, MB): `DifficultyInstance` from the difficulty id, the
//! overworld clock time, the chunk's `InhabitedTime` and the moon brightness.
//!
//! The effective difficulty is the difficulty id times a scale: 0.75, plus a global part that
//! grows from 0 to 0.25 between game days 3 and 63 (`(time − 72000) / 1440000`), plus a local
//! part: the chunk's inhabited time over 3 600 000 ticks (times 0.75 below hard), plus the moon
//! brightness quarter capped by the global part, halved on easy. Peaceful is always 0.

use crate::world::BlockWorld;
use plank_types::{BlockPos, ChunkPos};

/// `DifficultyInstance`: the effective difficulty and the special multiplier at a place.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DifficultyInstance {
    /// The difficulty id (0 peaceful, 1 easy, 2 normal, 3 hard).
    pub base: i32,
    /// `effectiveDifficulty`.
    pub effective: f32,
}

/// `DIFFICULTY_TIME_GLOBAL_OFFSET`.
const GLOBAL_OFFSET: f32 = -72000.0;
/// `MAX_DIFFICULTY_TIME_GLOBAL`.
const MAX_GLOBAL: f32 = 1_440_000.0;
/// `MAX_DIFFICULTY_TIME_LOCAL`.
const MAX_LOCAL: f32 = 3_600_000.0;

impl DifficultyInstance {
    /// The local difficulty of difficulty `difficulty` at `day_time` (the overworld clock), in
    /// a chunk inhabited for `inhabited_time` ticks, under a moon of brightness
    /// `moon_brightness`.
    #[allow(
        clippy::cast_precision_loss,
        reason = "vanilla's (float) casts of the clock and the inhabited time"
    )]
    pub fn new(difficulty: i32, day_time: i64, inhabited_time: i64, moon_brightness: f32) -> Self {
        if difficulty <= 0 {
            return Self {
                base: difficulty.max(0),
                effective: 0.0,
            };
        }
        let hard = difficulty == 3;
        let global = ((day_time as f32 + GLOBAL_OFFSET) / MAX_GLOBAL).clamp(0.0, 1.0) * 0.25;
        let mut scale = 0.75 + global;
        let mut local =
            (inhabited_time as f32 / MAX_LOCAL).clamp(0.0, 1.0) * if hard { 1.0 } else { 0.75 };
        local += (moon_brightness * 0.25).clamp(0.0, global);
        if difficulty == 1 {
            local *= 0.5;
        }
        scale += local;
        #[allow(clippy::cast_precision_loss, reason = "a difficulty id 0..=3")]
        let effective = difficulty as f32 * scale;
        Self {
            base: difficulty,
            effective,
        }
    }

    /// `ServerLevel.getCurrentDifficultyAt(pos)`: the level's difficulty, day time and moon
    /// brightness from its environment, the inhabited time of the chunk at `pos` (no chunk: 0
    /// and no moon, as vanilla).
    pub fn at(world: &dyn BlockWorld, pos: BlockPos) -> Self {
        let environment = world.context_ref().environment;
        let chunk = world.chunk_at(ChunkPos::new(pos.x >> 4, pos.z >> 4));
        let (inhabited, moon) = chunk.map_or((0, 0.0), |c| {
            (c.inhabited_time(), environment.moon_brightness)
        });
        Self::new(
            environment.difficulty,
            environment.day_time,
            inhabited,
            moon,
        )
    }

    /// `getEffectiveDifficulty`.
    pub const fn effective_difficulty(&self) -> f32 {
        self.effective
    }

    /// `getSpecialMultiplier`: 0 below 2, 1 above 4, linear between.
    pub fn special_multiplier(&self) -> f32 {
        if self.effective < 2.0 {
            0.0
        } else if self.effective > 4.0 {
            1.0
        } else {
            (self.effective - 2.0) / 2.0
        }
    }

    /// `isHard`: the effective difficulty is at least 3.
    pub fn is_hard(&self) -> bool {
        self.effective >= 3.0
    }

    /// `isHarderThan(threshold)`.
    pub fn is_harder_than(&self, threshold: f32) -> bool {
        self.effective > threshold
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "exact vanilla values")]
mod tests {
    use super::*;

    /// A new world (time below 72000, nothing inhabited): `id × 0.75`, so the special
    /// multiplier is 0 on normal and 0.125 on hard (research M1.7); peaceful is 0.
    #[test]
    fn new_world_values() {
        assert_eq!(DifficultyInstance::new(0, 18000, 0, 1.0).effective, 0.0);
        assert_eq!(DifficultyInstance::new(1, 18000, 0, 1.0).effective, 0.75);
        let normal = DifficultyInstance::new(2, 18000, 0, 1.0);
        assert_eq!(normal.effective, 1.5);
        assert_eq!(normal.special_multiplier(), 0.0);
        let hard = DifficultyInstance::new(3, 18000, 0, 1.0);
        assert_eq!(hard.effective, 2.25);
        assert_eq!(hard.special_multiplier(), 0.125);
        assert!(!hard.is_hard());
    }

    /// Partial growth: the moon term is capped by the (still small) global part, and on easy
    /// the halving applies to the whole local term after that cap; before the growth window
    /// opens the global part and the moon term are both zero.
    #[test]
    fn partial_growth_moon_cap_and_easy_halving() {
        // Day time 792000: global part 0.125. Full moon would add 0.25, capped to 0.125.
        let normal = DifficultyInstance::new(2, 792_000, 0, 1.0);
        assert_eq!(normal.effective, 2.0 * (0.75 + 0.125 + 0.125));
        let easy = DifficultyInstance::new(1, 792_000, 0, 1.0);
        assert_eq!(easy.effective, 0.75 + 0.125 + 0.125 * 0.5);
        // Half the inhabited time, no moon: hard pays the full half, others three quarters.
        let hard = DifficultyInstance::new(3, 792_000, 1_800_000, 0.0);
        assert_eq!(hard.effective, 3.0 * (0.75 + 0.125 + 0.5));
        let normal = DifficultyInstance::new(2, 792_000, 1_800_000, 0.0);
        assert_eq!(normal.effective, 2.0 * (0.75 + 0.125 + 0.375));
        // Before day 3 of growth: global 0 (and the moon term capped by it to 0).
        let early = DifficultyInstance::new(2, 0, 1_800_000, 1.0);
        assert_eq!(early.effective, 2.0 * (0.75 + 0.375));
        // A negative id is peaceful with its base clamped to 0.
        let negative = DifficultyInstance::new(-1, 792_000, 1_800_000, 1.0);
        assert_eq!((negative.base, negative.effective), (0, 0.0));
    }

    /// The global part tops out at 0.25 after day 63 and lets the moon count; the local part
    /// tops out after 3 600 000 inhabited ticks (0.75 below hard) and is halved on easy.
    #[test]
    fn grown_world_values() {
        let hard = DifficultyInstance::new(3, 2_000_000, 4_000_000, 1.0);
        assert_eq!(hard.effective, 3.0 * (0.75 + 0.25 + 1.0 + 0.25));
        assert_eq!(hard.special_multiplier(), 1.0);
        assert!(hard.is_hard());
        let easy = DifficultyInstance::new(1, 2_000_000, 4_000_000, 1.0);
        assert_eq!(easy.effective, 1.5);
        let normal = DifficultyInstance::new(2, 2_000_000, 0, 0.5);
        assert_eq!(normal.effective, 2.0 * (1.0 + 0.125));
        assert_eq!(normal.special_multiplier(), 0.125);
    }
}
