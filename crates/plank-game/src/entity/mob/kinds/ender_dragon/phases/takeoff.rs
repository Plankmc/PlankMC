//! `DragonTakeoffPhase`: climbs away from the podium after a sitting phase, back to the
//! holding pattern once it is ten blocks from the exit portal.
//!
//! Its `navigateToNextPathNode` advances the path first and then reads the node (unlike the
//! holding pattern's), so the first node is skipped.
//!
//! Draws: one `E.nextFloat` per node for the target height.

use crate::entity::mob::kinds::ender_dragon::flight::DragonPath;
use crate::entity::mob::kinds::ender_dragon::movement::head_look_vector;
use crate::entity::mob::kinds::ender_dragon::phases::{
    DragonPhase, PhaseCx, PhaseOutcome, center_dist_sqr,
};
use plank_types::Vec3;

/// The takeoff's fields.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TakeoffPhase {
    /// `firstTick`.
    pub first_tick: bool,
    /// `currentPath`.
    pub path: Option<DragonPath>,
    /// `targetLocation`.
    pub target: Option<Vec3>,
}

impl TakeoffPhase {
    /// `begin`.
    pub fn begin(&mut self) {
        self.first_tick = true;
        self.path = None;
        self.target = None;
    }

    /// `doServerTick`.
    pub fn tick(&mut self, cx: &mut PhaseCx<'_>) -> PhaseOutcome {
        if self.first_tick || self.path.is_none() {
            self.first_tick = false;
            self.find_new_target(cx);
            return PhaseOutcome::NONE;
        }
        if still_near_podium(cx) {
            PhaseOutcome::NONE
        } else {
            PhaseOutcome::to(DragonPhase::HoldingPattern)
        }
    }

    /// `findNewTarget`.
    fn find_new_target(&mut self, cx: &mut PhaseCx<'_>) {
        let current = cx.find_closest_node();
        // `getHeadLookVector` in the takeoff: the view vector with the pitch pushed up the
        // closer the dragon is to the podium (`-6 / dist * 1.5 * 5`), the pitch put back after.
        let egg = cx.heightmap_pos(cx.fight_origin.0, cx.fight_origin.2);
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
        let dist = (((center_dist_sqr(egg, cx.body.pos).sqrt()) as f32) / 4.0).max(1.0);
        let y_offset = 6.0_f32 / dist;
        let mut tilted = *cx.body;
        tilted.pitch = -y_offset * 1.5 * 5.0;
        let look = head_look_vector(&tilted);
        let mut target = cx.find_closest_node_at(-look.x * 40.0, 105.0, -look.z * 40.0);
        if cx.fight.is_some_and(|fight| fight.alive_crystals > 0) {
            target %= 12;
        } else {
            target = (target.wrapping_sub(12) & 7) + 12;
        }
        self.path = cx.find_path(current, target, None);
        self.navigate(cx);
    }

    /// `navigateToNextPathNode`.
    fn navigate(&mut self, cx: &mut PhaseCx<'_>) {
        let Some(flown) = &mut self.path else {
            return;
        };
        // This phase steps past the first node before reading the next one, so the
        // opening node of the path is never flown to.
        flown.advance();
        if flown.is_done() {
            return;
        }
        let next_pos = flown.next_node_pos();
        flown.advance();
        #[allow(clippy::cast_precision_loss, reason = "small block coordinates")]
        let node_height = next_pos.1 as f32;
        // Draw order matters: the height is drawn only after the second advance.
        let drawn_height = redrawn_height_above(node_height, cx.random());
        self.target = Some(Vec3::new(
            f64::from(next_pos.0),
            f64::from(drawn_height),
            f64::from(next_pos.2),
        ));
    }
}

/// A target height drawn above `base_y`, redrawn until it is not below the base: each
/// attempt is one float draw added to the base height.
fn redrawn_height_above(base_y: f32, random: &mut crate::util::java_random::JavaRandom) -> f32 {
    loop {
        let drawn = base_y + random.next_float() * 20.0;
        if drawn >= base_y {
            return drawn;
        }
    }
}

/// Whether the dragon is still within ten blocks of the podium's centre block.
fn still_near_podium(cx: &PhaseCx<'_>) -> bool {
    let podium_top = cx.heightmap_pos(cx.fight_origin.0, cx.fight_origin.2);
    closer_to_center_than(podium_top, cx.body.pos, 10.0)
}

/// `Vec3.closerThan` of a block's centre: `pos` is within `distance` of `(x + 0.5, y + 0.5,
/// z + 0.5)`.
pub fn closer_to_center_than(block: (i32, i32, i32), pos: Vec3, distance: f64) -> bool {
    let center = Vec3::new(
        f64::from(block.0) + 0.5,
        f64::from(block.1) + 0.5,
        f64::from(block.2) + 0.5,
    );
    pos.distance_squared(center) < distance * distance
}
