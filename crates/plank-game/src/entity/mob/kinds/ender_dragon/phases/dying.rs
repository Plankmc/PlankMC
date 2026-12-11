//! `DragonDeathPhase`: the death flight. It heads for the exit portal's top; far from it the
//! dragon keeps one health, near it (or when the distance is out of the range) its health
//! falls to zero so the death animation can run.
//!
//! Draws: none on the server.

use crate::entity::mob::kinds::ender_dragon::phases::{PhaseCx, PhaseOutcome};
use plank_types::Vec3;

/// The dying phase's fields.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DyingPhase {
    /// `targetLocation`.
    pub target: Option<Vec3>,
    /// `time`.
    pub time: i32,
}

impl DyingPhase {
    /// `begin`.
    pub fn begin(&mut self) {
        self.target = None;
        self.time = 0;
    }

    /// `doServerTick`.
    pub fn tick(&mut self, cx: &mut PhaseCx<'_>) -> PhaseOutcome {
        self.time += 1;
        if self.target.is_none() {
            let egg = cx.heightmap_pos(cx.fight_origin.0, cx.fight_origin.2);
            self.target = Some(Vec3::new(
                f64::from(egg.0) + 0.5,
                f64::from(egg.1),
                f64::from(egg.2) + 0.5,
            ));
        }
        let Some(target) = self.target else {
            return PhaseOutcome::NONE;
        };
        let dist = target.distance_squared(cx.body.pos);
        if dist.partial_cmp(&100.0) != Some(std::cmp::Ordering::Less)
            && dist.partial_cmp(&22500.0) != Some(std::cmp::Ordering::Greater)
        {
            cx.body.health = 1.0;
        } else {
            cx.body.health = 0.0;
        }
        PhaseOutcome::NONE
    }
}
