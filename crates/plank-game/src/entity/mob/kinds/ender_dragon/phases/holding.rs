//! `DragonHoldingPatternPhase`: circles the island on the 24-node graph, and decides when to
//! strafe a player or head for the podium.
//!
//! Each node change draws the next node (`E.nextInt(8)` for a direction toggle) and the
//! target's height (`E.nextFloat`). When a path is done, `E.nextInt(crystals + 3)` may send the
//! dragon to the landing approach, and a nearby player may start a strafe.

use crate::entity::mob::kinds::ender_dragon::flight::DragonPath;
use crate::entity::mob::kinds::ender_dragon::phases::{
    DragonFightLink, DragonPhase, PhaseCx, PhaseOutcome, nearest_player_to,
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
            return self.choose_next_leg(cx);
        }
        PhaseOutcome::NONE
    }

    /// Choose the next leg when the current one is spent: first the leaving gates, then
    /// a fresh berth. Advancing before steering matters: steering reads the following
    /// slot, not the one just built.
    fn choose_next_leg(&mut self, cx: &mut PhaseCx<'_>) -> PhaseOutcome {
        if self.path.as_ref().is_some_and(DragonPath::is_done)
            && let Some(verdict) = Self::consider_leaving_circle(cx)
        {
            return verdict;
        }
        if self.path.as_ref().is_none_or(DragonPath::is_done) {
            let (nearest_slot, berth) = self.pick_following_berth(cx);
            self.path = cx.find_path(nearest_slot, berth, None);
            if let Some(leg) = &mut self.path {
                leg.advance();
            }
        }
        self.navigate(cx);
        PhaseOutcome::NONE
    }

    /// The leaving gates, in draw order with short circuit: the landing gate over the
    /// live beacon count, then, only with a visitor near the podium column, the gap
    /// gate and the beacon gate.
    fn consider_leaving_circle(cx: &mut PhaseCx<'_>) -> Option<PhaseOutcome> {
        let beacon_count = cx.fight.map_or(0, |link| link.alive_crystals);
        if cx.random().next_int(beacon_count + 3) == 0 {
            return Some(PhaseOutcome::to(DragonPhase::LandingApproach));
        }
        let podium_column = cx.heightmap_pos(cx.fight_origin.0, cx.fight_origin.2);
        let visitor = nearest_player_to(cx, podium_column);
        let scaled_gap = visitor.map_or(64.0, |(_, feet)| {
            let sideways_gap = f64::from(podium_column.0) + 0.5 - feet.x;
            let vertical_gap = f64::from(podium_column.1) + 0.5 - feet.y;
            let depth_gap = f64::from(podium_column.2) + 0.5 - feet.z;
            (sideways_gap * sideways_gap + vertical_gap * vertical_gap + depth_gap * depth_gap)
                / 512.0
        });
        if let Some((who, _)) = visitor
            && (cx.random().next_int(scaled_gap as i32 + 2) == 0
                || cx.random().next_int(beacon_count + 2) == 0)
        {
            let mut verdict = PhaseOutcome::NONE;
            verdict.set = Some(DragonPhase::StrafePlayer);
            verdict.strafe_target = Some(who);
            return Some(verdict);
        }
        None
    }

    /// The berth after the nearest slot: step from it, then wrap the choice.
    fn pick_following_berth(&mut self, cx: &mut PhaseCx<'_>) -> (usize, usize) {
        let (nearest_slot, stepped) = self.step_from_nearest(cx);
        (nearest_slot, Self::wrap_berth_choice(stepped, cx.fight))
    }

    /// Step from the nearest slot: the direction draw flips the sense (and jumps half
    /// the ring) before the single step in the resulting sense.
    fn step_from_nearest(&mut self, cx: &mut PhaseCx<'_>) -> (usize, i32) {
        let nearest_slot = cx.find_closest_node();
        let mut berth_choice = i32::try_from(nearest_slot).unwrap_or(12);
        if cx.random().next_int(8) == 0 {
            self.clockwise = !self.clockwise;
            berth_choice = berth_choice.wrapping_add(6);
        }
        if self.clockwise {
            berth_choice = berth_choice.wrapping_add(1);
        } else {
            berth_choice = berth_choice.wrapping_sub(1);
        }
        (nearest_slot, berth_choice)
    }

    /// Wrap the stepped choice onto the ring; the shape differs with a live fight link.
    fn wrap_berth_choice(mut berth_choice: i32, link: Option<DragonFightLink>) -> usize {
        if link.is_some_and(|fight| fight.alive_crystals >= 0) {
            berth_choice %= 12;
            if berth_choice < 0 {
                berth_choice += 12;
            }
        } else {
            berth_choice -= 12;
            berth_choice &= 7;
            berth_choice += 12;
        }
        usize::try_from(berth_choice).unwrap_or(12)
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
