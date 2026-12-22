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
            let origin_slot = cx.find_closest_node();
            let podium_top = cx.heightmap_pos(cx.fight_origin.0, cx.fight_origin.2);
            #[allow(clippy::cast_precision_loss, reason = "small block coordinates")]
            let circle_slot = match nearest_player_to(cx, podium_top) {
                Some((_, closest_player)) => {
                    let aim = normalize(Vec3::new(closest_player.x, 0.0, closest_player.z));
                    cx.find_closest_node_at(-aim.x * 40.0, 105.0, -aim.z * 40.0)
                }
                None => cx.find_closest_node_at(40.0, f64::from(podium_top.1), 0.0),
            };
            let endpoint = DragonNode::new(podium_top.0, podium_top.1, podium_top.2);
            self.path = cx.find_path(origin_slot, circle_slot, Some(endpoint));
            if let Some(flown) = &mut self.path {
                flown.advance();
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
