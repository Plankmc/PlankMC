//! `DragonLandingPhase` and `DragonHoverPhase`: the descent onto the exit portal's top and
//! the in-place hover.
//!
//! The landing phase flies at 1.5 with its own turn speed, and when it is within one block of
//! the podium it resets the flame count and starts scanning. The hover phase is sitting: it
//! keeps its position as the target and flies at 1.0.
//!
//! Draws: none.

use crate::entity::mob::kinds::ender_dragon::phases::{DragonPhase, PhaseCx, PhaseOutcome};
use plank_types::Vec3;

/// The landing's fields.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LandingPhase {
    /// `targetLocation`.
    pub target: Option<Vec3>,
}

impl LandingPhase {
    /// `begin`.
    pub fn begin(&mut self) {
        self.target = None;
    }

    /// `doServerTick`.
    pub fn tick(&mut self, cx: &mut PhaseCx<'_>) -> PhaseOutcome {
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
        if target.distance_squared(cx.body.pos) < 1.0 {
            return PhaseOutcome {
                reset_flame_count: true,
                ..PhaseOutcome::to(DragonPhase::SittingScanning)
            };
        }
        PhaseOutcome::NONE
    }
}

/// The hover's fields.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HoverPhase {
    /// `targetLocation`.
    pub target: Option<Vec3>,
}

impl HoverPhase {
    /// `begin`.
    pub fn begin(&mut self) {
        self.target = None;
    }

    /// `doServerTick`: stay where it is.
    pub fn tick(&mut self, cx: &mut PhaseCx<'_>) -> PhaseOutcome {
        if self.target.is_none() {
            self.target = Some(cx.body.pos);
        }
        PhaseOutcome::NONE
    }
}
