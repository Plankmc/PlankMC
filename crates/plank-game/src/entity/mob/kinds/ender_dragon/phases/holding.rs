//! `DragonHoldingPatternPhase`: circles the island on the 24-node graph, and decides when to
//! strafe a player or head for the podium.
//!
//! Each node change draws the next node (`E.nextInt(8)` for a direction toggle) and the
//! target's height (`E.nextFloat`). When a path is done, `E.nextInt(crystals + 3)` may send the
//! dragon to the landing approach, and a nearby player may start a strafe.

use crate::entity::mob::kinds::ender_dragon::flight::DragonPath;
use crate::entity::mob::kinds::ender_dragon::phases::{
    DragonPhase, PhaseCx, PhaseOutcome, nearest_player_to,
};

/// The holding pattern's fields.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HoldingPhase {
    /// `currentPath`.
    pub path: Option<DragonPath>,
    /// `targetLocation`.
    pub target: Option<plank_types::Vec3>,
    /// `clockwise`.
    pub clockwise: bool,
}

impl HoldingPhase {
    /// `begin`: forget the path and target.
    pub fn begin(&mut self) {
        self.path = None;
        self.target = None;
    }

    /// `doServerTick`.
    pub fn tick(&mut self, cx: &mut PhaseCx<'_>) -> PhaseOutcome {
        let dist = self
            .target
            .map_or(0.0, |target| target.distance_squared(cx.body.pos));
        if dist < 100.0 || dist > 22500.0 {
            return self.find_new_target(cx);
        }
        PhaseOutcome::NONE
    }

    /// `findNewTarget`.
    fn find_new_target(&mut self, cx: &mut PhaseCx<'_>) -> PhaseOutcome {
        let mut outcome = PhaseOutcome::NONE;
        if self.path.as_ref().is_some_and(DragonPath::is_done) {
            let crystals = cx.fight.map_or(0, |fight| fight.alive_crystals);
            if cx.random().next_int(crystals + 3) == 0 {
                return PhaseOutcome::to(DragonPhase::LandingApproach);
            }
            let egg = cx.heightmap_pos(cx.fight_origin.0, cx.fight_origin.2);
            let player = nearest_player_to(cx, egg);
            let dist_sqr = player.map_or(64.0, |(_, pos)| {
                let dx = f64::from(egg.0) + 0.5 - pos.x;
                let dy = f64::from(egg.1) + 0.5 - pos.y;
                let dz = f64::from(egg.2) + 0.5 - pos.z;
                (dx * dx + dy * dy + dz * dz) / 512.0
            });
            if let Some((reference, _)) = player
                && (cx.random().next_int(dist_sqr as i32 + 2) == 0
                    || cx.random().next_int(crystals + 2) == 0)
            {
                outcome.set = Some(DragonPhase::StrafePlayer);
                outcome.strafe_target = Some(reference);
                return outcome;
            }
        }
        if self.path.as_ref().is_none_or(DragonPath::is_done) {
            let current = cx.find_closest_node();
            let mut target = i32::try_from(current).unwrap_or(12);
            if cx.random().next_int(8) == 0 {
                self.clockwise = !self.clockwise;
                target = target.wrapping_add(6);
            }
            if self.clockwise {
                target = target.wrapping_add(1);
            } else {
                target = target.wrapping_sub(1);
            }
            if cx.fight.is_some_and(|fight| fight.alive_crystals >= 0) {
                target %= 12;
                if target < 0 {
                    target += 12;
                }
            } else {
                target -= 12;
                target &= 7;
                target += 12;
            }
            let target = usize::try_from(target).unwrap_or(12);
            self.path = cx.find_path(current, target, None);
            if let Some(path) = &mut self.path {
                path.advance();
            }
        }
        self.navigate(cx);
        outcome
    }

    /// `navigateToNextPathNode`.
    pub fn navigate(&mut self, cx: &mut PhaseCx<'_>) {
        let Some(path) = &mut self.path else {
            return;
        };
        if path.is_done() {
            return;
        }
        let current = path.next_node_pos();
        path.advance();
        #[allow(clippy::cast_precision_loss, reason = "small block coordinates")]
        let base = current.1 as f32;
        let y = loop {
            let y = base + cx.random().next_float() * 20.0;
            if y >= base {
                break y;
            }
        };
        self.target = Some(plank_types::Vec3::new(
            f64::from(current.0),
            f64::from(y),
            f64::from(current.2),
        ));
    }
}
