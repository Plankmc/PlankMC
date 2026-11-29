//! Local difficulty (M11a design D9, MB): `DifficultyInstance` from the difficulty id, the day
//! time, the chunk's `InhabitedTime` and the moon brightness.
#![allow(
    dead_code,
    unused_imports,
    unused_variables,
    clippy::unused_self,
    clippy::needless_pass_by_value,
    clippy::trivially_copy_pass_by_ref,
    clippy::unnecessary_wraps,
    clippy::too_many_arguments,
    clippy::return_self_not_must_use,
    reason = "SK stub: MB fills the bodies and drops this allow"
)]

/// `DifficultyInstance`: the effective difficulty and the special multiplier at a place.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DifficultyInstance {
    /// The difficulty id (0 peaceful, 1 easy, 2 normal, 3 hard).
    pub base: i32,
    /// `effectiveDifficulty`.
    pub effective: f32,
}

impl DifficultyInstance {
    /// The local difficulty of difficulty `difficulty` at `day_time`, in a chunk inhabited for
    /// `inhabited_time` ticks, under a moon of brightness `moon_brightness`.
    pub fn new(difficulty: i32, day_time: i64, inhabited_time: i64, moon_brightness: f32) -> Self {
        Self {
            base: difficulty,
            effective: 0.0,
        }
    }

    /// `getEffectiveDifficulty`.
    pub const fn effective_difficulty(&self) -> f32 {
        self.effective
    }

    /// `getSpecialMultiplier`.
    pub fn special_multiplier(&self) -> f32 {
        0.0
    }

    /// `isHarderThan(threshold)`.
    pub fn is_harder_than(&self, threshold: f32) -> bool {
        self.effective > threshold
    }
}
