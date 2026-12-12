//! `DragonLandingApproachPhase`: flies a graph path toward the podium, then the landing
//! phase. Its path ends at a final node on the exit portal's top, so the last node it flies
//! to hangs below the island.
//!
//! Draws: one `E.nextFloat` per node for the target height, exactly as the holding pattern.

use crate::entity::mob::kinds::ender_dragon::flight::{DragonNode, DragonPath};
use crate::entity::mob::kinds::ender_dragon::movement::normalize;
use crate::entity::mob::kinds::ender_dragon::phases::{
    DragonPhase, PhaseCx, PhaseOutcome, nearest_player_to,
};
use plank_types::Vec3;

/// The landing approach's fields.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ApproachPhase {
    /// `currentPath`.
    pub path: Option<DragonPath>,
    /// `targetLocation`.
    pub target: Option<Vec3>,
}

impl ApproachPhase {
    /// `begin`.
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
        if self.path.as_ref().is_none_or(DragonPath::is_done) {
            let current = cx.find_closest_node();
            let egg = cx.heightmap_pos(cx.fight_origin.0, cx.fight_origin.2);
            let target = if let Some((_, player)) = nearest_player_to(cx, egg) {
                let aim = normalize(Vec3::new(player.x, 0.0, player.z));
                #[allow(clippy::cast_precision_loss, reason = "small block coordinates")]
                cx.find_closest_node_at(-aim.x * 40.0, 105.0, -aim.z * 40.0)
            } else {
                #[allow(clippy::cast_precision_loss, reason = "small block coordinates")]
                cx.find_closest_node_at(40.0, f64::from(egg.1), 0.0)
            };
            let final_node = DragonNode::new(egg.0, egg.1, egg.2);
            self.path = cx.find_path(current, target, Some(final_node));
            if let Some(path) = &mut self.path {
                path.advance();
            }
        }
        self.navigate(cx);
        if self.path.as_ref().is_some_and(DragonPath::is_done) {
            return PhaseOutcome::to(DragonPhase::Landing);
        }
        PhaseOutcome::NONE
    }

    /// `navigateToNextPathNode`.
    fn navigate(&mut self, cx: &mut PhaseCx<'_>) {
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
        self.target = Some(Vec3::new(
            f64::from(current.0),
            f64::from(y),
            f64::from(current.2),
        ));
    }
}
