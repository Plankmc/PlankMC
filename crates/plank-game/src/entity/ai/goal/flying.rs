//! The flying goals and move control (M11d PR): `FlyingMoveControl`, `ParrotWanderGoal`
//! (a water-avoiding flying wander with the parrot's tree search), `LandOnOwnersShoulderGoal`
//! and `FollowMobGoal`, plus the tamable panic wrapper whose class name is
//! `TamableAnimalPanicGoal`.
//!
//! The parrot is the first flying goal mob: the navigation is a `FlyingPathNavigation` and
//! the move control is vanilla's `FlyingMoveControl(mob, maxTurn 10, hoversInPlace false)`,
//! run through the species move-control hook.

use plank_types::{BlockPos, Vec3};

use super::{Flags, LOOK, MOVE};
use crate::entity::EntityRef;
use crate::entity::ai::control::{MoveControl, MoveOperation, rotlerp};
use crate::entity::ai::goal::animal::PanicGoal;
use crate::entity::ai::goal::movement::RandomStrollGoal;
use crate::entity::ai::goal::tame;
use crate::entity::ai::{AiCx, Navigator, random_pos};
use crate::entity::mob::MobCtx;
use crate::entity::mob::shoulder;

/// The parrot's move control's max turn (degrees per tick), `FlyingMoveControl(mob, 10,
/// false)`.
pub const PARROT_MAX_TURN: f32 = 10.0;
/// The allay's move control's max turn, `FlyingMoveControl(mob, 20, true)`.
pub const ALLAY_MAX_TURN: f32 = 20.0;

/// The flying tick on the mob: always handled here instead of by the default control.
/// Gravity is off while moving and comes back when idle unless the control hovers in
/// place (the parrot does not, the allay does).
pub fn flying_move_tick(cx: &mut MobCtx<'_>, moves: &mut MoveControl, max_turn: f32) {
    flying_move_tick_with(cx, moves, max_turn, false);
}

/// How a control measures the horizontal span of its gap to the wanted point. The two
/// forms can differ in the last bit, so each control keeps the measure it has always
/// used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HorizontalSpan {
    /// The square root of the summed squares of the components.
    RootOfSquares,
    /// The hypotenuse of the two components.
    Hypotenuse,
}

/// One worked-out flight steer, before anything is written: the turned heading, the
/// pace, and optionally the turned climb pitch with its vertical input.
pub(crate) struct FlightSteerPlan {
    /// The heading after the turn toward the wanted point.
    pub heading: f32,
    /// The pace (also the forward input for the controls that drive it).
    pub pace: f32,
    /// The turned pitch and the vertical input, when the climb is guided at all.
    pub climb: Option<(f32, f32)>,
}

/// The heading facing along `gap`, turned from `current` by at most a quarter turn.
/// The degree value narrows to a single-precision float before the quarter turn comes
/// off; the divisor is the caller's own pinned form.
#[allow(clippy::cast_possible_truncation, reason = "the narrowing is pinned")]
fn heading_turn(current: f32, gap: Vec3, pi_divisor: f64) -> f32 {
    let wanted = (crate::util::mth::atan2(gap.z, gap.x) * 180.0 / pi_divisor) as f32 - 90.0;
    rotlerp(current, wanted, 90.0)
}

/// The pace for this tick: the speed modifier times the walking attribute on the
/// ground, the flying attribute in the air, narrowed to a single-precision float after
/// the product. The ground-contact choice is pinned.
#[allow(clippy::cast_possible_truncation, reason = "the narrowing is pinned")]
fn flight_pace(cx: &MobCtx<'_>, moves: &MoveControl) -> f32 {
    let attribute = if cx.base().on_ground {
        "minecraft:movement_speed"
    } else {
        "minecraft:flying_speed"
    };
    (moves.speed_modifier * cx.attribute(attribute)) as f32
}

/// The guided climb, when there is one: either gap component beyond the small
/// threshold turns the pitch (by at most `max_turn`) toward the wanted point, and the
/// vertical input takes the pace's sign from the vertical gap's sign. The wanted pitch
/// is the negated narrowed degree value; the threshold test and the sign choice are
/// pinned.
#[allow(clippy::cast_possible_truncation, reason = "the narrowing is pinned")]
fn climb_turn(
    current_pitch: f32,
    rise: f64,
    horizontal: f64,
    pace: f32,
    max_turn: f32,
    pi_divisor: f64,
) -> Option<(f32, f32)> {
    if rise.abs() > f64::from(1.0e-5_f32) || horizontal.abs() > f64::from(1.0e-5_f32) {
        let wanted_pitch =
            -((crate::util::mth::atan2(rise, horizontal) * 180.0 / pi_divisor) as f32);
        let turned = rotlerp(current_pitch, wanted_pitch, max_turn);
        let vertical_input = if rise > 0.0 { pace } else { -pace };
        Some((turned, vertical_input))
    } else {
        None
    }
}

/// Work out the steer toward the wanted point, or `None` when the squared gap is below
/// the caller's tiny-distance limit (the caller then just clears the inputs). The
/// limit and the pi divisor arrive in the caller's own pinned forms, and the heading
/// is worked out before the pace is chosen. Writing the plan out is the caller's job,
/// so each control keeps its own write order and side effects around it.
pub(crate) fn plan_flight_steer(
    cx: &MobCtx<'_>,
    moves: &MoveControl,
    max_turn: f32,
    pi_divisor: f64,
    tiny_span_sqr_limit: f64,
    span_measure: HorizontalSpan,
) -> Option<FlightSteerPlan> {
    let here = cx.base().pos;
    let there = moves.wanted;
    let gap = Vec3::new(there.x - here.x, there.y - here.y, there.z - here.z);
    let span_sqr = gap.x * gap.x + gap.y * gap.y + gap.z * gap.z;
    if span_sqr < tiny_span_sqr_limit {
        return None;
    }
    let heading = heading_turn(cx.base().yaw, gap, pi_divisor);
    let pace = flight_pace(cx, moves);
    let horizontal = match span_measure {
        HorizontalSpan::RootOfSquares => (gap.x * gap.x + gap.z * gap.z).sqrt(),
        HorizontalSpan::Hypotenuse => gap.x.hypot(gap.z),
    };
    let climb = climb_turn(
        cx.base().pitch,
        gap.y,
        horizontal,
        pace,
        max_turn,
        pi_divisor,
    );
    Some(FlightSteerPlan {
        heading,
        pace,
        climb,
    })
}

/// Clear the vertical and forward inputs (the idle and tiny-target endings shared by
/// the flying controls).
pub(crate) fn clear_flight_inputs(cx: &mut MobCtx<'_>) {
    let body = &mut cx.mob_mut().mob.body;
    body.yya = 0.0;
    body.zza = 0.0;
}

/// Write a worked-out steer out: heading, pace, then the climb. `drives_forward`
/// separates the controls that also feed the pace into the forward input from the one
/// that never writes it.
pub(crate) fn apply_flight_plan(cx: &mut MobCtx<'_>, plan: &FlightSteerPlan, drives_forward: bool) {
    cx.base_mut().yaw = plan.heading;
    cx.mob_mut().mob.body.speed = plan.pace;
    if drives_forward {
        cx.mob_mut().mob.body.zza = plan.pace;
    }
    if let Some((pitch, vertical_input)) = plan.climb {
        cx.base_mut().pitch = pitch;
        cx.mob_mut().mob.body.yya = vertical_input;
    }
}

/// [`flying_move_tick`] with the hovering flag: when it hovers, the idle branch keeps
/// gravity off. The operation is consumed and gravity is set before the gap is even
/// measured.
pub fn flying_move_tick_with(
    cx: &mut MobCtx<'_>,
    moves: &mut MoveControl,
    max_turn: f32,
    hovers_in_place: bool,
) {
    if moves.operation != MoveOperation::MoveTo {
        if !hovers_in_place {
            cx.base_mut().no_gravity = false;
        }
        clear_flight_inputs(cx);
        return;
    }
    moves.operation = MoveOperation::Wait;
    cx.base_mut().no_gravity = true;
    let plan = plan_flight_steer(
        cx,
        moves,
        max_turn,
        f64::from(std::f32::consts::PI),
        f64::from(2.500_000_3e-7_f32),
        HorizontalSpan::RootOfSquares,
    );
    match plan {
        Some(plan) => apply_flight_plan(cx, &plan, true),
        None => clear_flight_inputs(cx),
    }
}

/// The flying goals of the D1 family.
#[derive(Debug, Clone, PartialEq)]
pub enum FlyingGoal {
    /// `TamableAnimal.TamableAnimalPanicGoal` (the wrapped `PanicGoal`).
    TamablePanic(PanicGoal),
    /// `Parrot.ParrotWanderGoal`.
    ParrotWander(ParrotWander),
    /// `LandOnOwnersShoulderGoal`.
    LandOnShoulder(LandOnShoulder),
    /// `FollowMobGoal`.
    FollowMob(FollowMob),
}

impl FlyingGoal {
    /// Every goal of the enum, in declaration order (the seam tests).
    pub fn all() -> Vec<Self> {
        vec![
            Self::TamablePanic(PanicGoal::new(1.25)),
            Self::ParrotWander(ParrotWander::new(1.0)),
            Self::LandOnShoulder(LandOnShoulder::default()),
            Self::FollowMob(FollowMob::new(1.0, 3.0, 7.0)),
        ]
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::TamablePanic(goal) => goal.flags(),
            Self::ParrotWander(goal) => goal.flags(),
            Self::LandOnShoulder(goal) => goal.flags(),
            Self::FollowMob(goal) => goal.flags(),
        }
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::TamablePanic(_) => "TamableAnimalPanicGoal",
            Self::ParrotWander(_) => "ParrotWanderGoal",
            Self::LandOnShoulder(_) => "LandOnOwnersShoulderGoal",
            Self::FollowMob(_) => "FollowMobGoal",
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::TamablePanic(goal) => goal.can_use(cx),
            Self::ParrotWander(goal) => goal.can_use(cx),
            Self::LandOnShoulder(goal) => goal.can_use(cx),
            Self::FollowMob(goal) => goal.can_use(cx),
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::TamablePanic(goal) => goal.can_continue(cx),
            Self::ParrotWander(goal) => goal.can_continue(cx),
            Self::LandOnShoulder(goal) => goal.can_continue(cx),
            Self::FollowMob(goal) => goal.can_continue(cx),
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        match self {
            Self::TamablePanic(goal) => goal.is_interruptable(),
            Self::ParrotWander(goal) => goal.is_interruptable(),
            Self::LandOnShoulder(goal) => goal.is_interruptable(),
            Self::FollowMob(goal) => goal.is_interruptable(),
        }
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::TamablePanic(goal) => goal.start(cx),
            Self::ParrotWander(goal) => goal.start(cx),
            Self::LandOnShoulder(goal) => goal.start(cx),
            Self::FollowMob(goal) => goal.start(cx),
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::TamablePanic(goal) => goal.stop(cx),
            Self::ParrotWander(goal) => goal.stop(cx),
            Self::LandOnShoulder(goal) => goal.stop(cx),
            Self::FollowMob(goal) => goal.stop(cx),
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::TamablePanic(goal) => goal.tick(cx),
            Self::ParrotWander(goal) => goal.tick(cx),
            Self::LandOnShoulder(goal) => goal.tick(cx),
            Self::FollowMob(goal) => goal.tick(cx),
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        match self {
            Self::TamablePanic(goal) => goal.requires_update_every_tick(),
            Self::ParrotWander(goal) => goal.requires_update_every_tick(),
            Self::LandOnShoulder(goal) => goal.requires_update_every_tick(),
            Self::FollowMob(goal) => goal.requires_update_every_tick(),
        }
    }
}

/// `Parrot.ParrotWanderGoal`: the water-avoiding flying wander with the parrot's tree search.
#[derive(Debug, Clone, PartialEq)]
pub struct ParrotWander {
    /// The wrapped `WaterAvoidingRandomFlyingGoal` state.
    pub stroll: RandomStrollGoal,
}

impl ParrotWander {
    /// `new ParrotWanderGoal(parrot, speed)`.
    pub fn new(speed: f64) -> Self {
        Self {
            stroll: RandomStrollGoal::water_avoiding(speed),
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if cx.mob.mob().mob.body.no_action_time >= 100 {
            return false;
        }
        let bound = super::reduced_tick_delay(self.stroll.interval);
        if cx.mob.e().next_int(bound) != 0 {
            return false;
        }
        let Some(pos) = self.position(cx) else {
            return false;
        };
        self.stroll.wanted = pos;
        true
    }

    /// `getPosition`: the parrot's in-water land pos, or a tree pos when the float draw says
    /// so, else the flying wander's position.
    fn position(&mut self, cx: &mut AiCx<'_, '_>) -> Option<Vec3> {
        let mut pos = None;
        if cx.mob.base().physics.in_water {
            pos = random_pos::land_pos(cx.mob, &*cx.nav, 15, 15);
        }
        if cx.mob.e().next_float() >= self.stroll.probability {
            pos = tree_pos(cx.mob, &*cx.nav);
        }
        pos.or_else(|| flying_pos(cx.mob, &*cx.nav))
    }

    /// `canContinueToUse`: the navigation is not done.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        !cx.nav.is_done()
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: moves to the wanted position.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let Vec3 { x, y, z } = self.stroll.wanted;
        cx.nav.move_to_pos(cx.mob, x, y, z, self.stroll.speed);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        cx.nav.stop();
    }

    /// `tick`: re-issues the move while nothing is running.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        if cx.nav.is_done() {
            let Vec3 { x, y, z } = self.stroll.wanted;
            cx.nav.move_to_pos(cx.mob, x, y, z, self.stroll.speed);
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `ParrotWanderGoal.getTreePos`: a leaves/log block below an empty spot with an empty
/// block above, in the 7x13x7 box around the mob (the mob's own column skipped).
fn tree_pos(cx: &mut MobCtx<'_>, nav: &dyn Navigator) -> Option<Vec3> {
    use crate::blocks::families::state;

    let mob_pos = cx.base().block_pos();
    let pos = cx.base().pos;
    let (min_x, min_y, min_z) = (floor(pos.x - 3.0), floor(pos.y - 6.0), floor(pos.z - 3.0));
    let (max_x, max_y, max_z) = (floor(pos.x + 3.0), floor(pos.y + 6.0), floor(pos.z + 3.0));
    for y in min_y..=max_y {
        for z in min_z..=max_z {
            for x in min_x..=max_x {
                let candidate = BlockPos::new(x, y, z);
                if candidate == mob_pos {
                    continue;
                }
                let below = BlockPos::new(x, y - 1, z);
                let below_state = cx.world.state(below);
                let can_sit_on = state::name(below_state) == "minecraft:leaves"
                    || state::in_static_tag(below_state, "minecraft:logs");
                if can_sit_on
                    && state::is_air(cx.world.state(candidate))
                    && state::is_air(cx.world.state(BlockPos::new(x, y + 1, z)))
                    && !random_pos::has_malus(cx, nav, candidate)
                {
                    return Some(Vec3::new(
                        f64::from(x) + 0.5,
                        f64::from(y),
                        f64::from(z) + 0.5,
                    ));
                }
            }
        }
    }
    None
}

/// `Mth.floor` of a coordinate.
fn floor(value: f64) -> i32 {
    #[allow(clippy::cast_possible_truncation)] // vanilla's (int) cast
    let truncated = value as i32;
    if value < f64::from(truncated) {
        truncated - 1
    } else {
        truncated
    }
}

/// `WaterAvoidingRandomFlyingGoal.getPosition`: `HoverRandomPos(8, 7)` then
/// `AirAndWaterRandomPos(8, 4, -2)` around the mob's view direction.
fn flying_pos(cx: &mut MobCtx<'_>, nav: &dyn Navigator) -> Option<Vec3> {
    let yaw = cx.base().yaw.to_radians();
    let (x_dir, z_dir) = (f64::from(-yaw.sin()), f64::from(yaw.cos()));
    hover_pos(cx, nav, 8, 7, x_dir, z_dir, 3, 1).or_else(|| {
        air_and_water_pos(
            cx,
            nav,
            8,
            4,
            -2,
            x_dir,
            z_dir,
            f64::from(std::f32::consts::FRAC_PI_2),
        )
    })
}

/// `HoverRandomPos.getPos(mob, 8, 7, xDir, zDir, PI/2, 3, 1)`.
#[allow(clippy::too_many_arguments, reason = "vanilla's signature")]
pub(crate) fn hover_pos(
    cx: &mut MobCtx<'_>,
    nav: &dyn Navigator,
    horizontal: i32,
    vertical: i32,
    x_dir: f64,
    z_dir: f64,
    hover_max: i32,
    hover_min: i32,
) -> Option<Vec3> {
    let restrict = random_pos::mob_restricted(cx, f64::from(horizontal));
    generate_random_pos(cx, |cx| {
        let direction = random_pos::random_direction_within_radians(
            cx,
            0.0,
            f64::from(horizontal),
            vertical,
            0,
            x_dir,
            z_dir,
            f64::from(std::f32::consts::FRAC_PI_2),
        )?;
        let pos = land_candidate(cx, nav, f64::from(horizontal), restrict, direction)?;
        let max_y = cx.world.min_y() + cx.world.height() - 1;
        let amount = cx.e().next_int(hover_max - hover_min + 1) + hover_min;
        let pos = move_up_to_above_solid(cx, pos, amount, max_y);
        let water = crate::fluids::state::fluid_state(cx.world.state(pos)).is_water();
        (!water && !random_pos::has_malus(cx, nav, pos)).then_some(pos)
    })
}

/// `AirAndWaterRandomPos.getPos(mob, 8, 4, -2, xDir, zDir, PI/2)` (also the brain's
/// `RandomStroll.fly`, which passes 10 and 7).
#[allow(clippy::too_many_arguments, reason = "vanilla's signature")]
pub(crate) fn air_and_water_pos(
    cx: &mut MobCtx<'_>,
    nav: &dyn Navigator,
    horizontal: i32,
    vertical: i32,
    flying_height: i32,
    x_dir: f64,
    z_dir: f64,
    max_radians: f64,
) -> Option<Vec3> {
    let restrict = random_pos::mob_restricted(cx, f64::from(horizontal));
    generate_random_pos(cx, |cx| {
        let direction = random_pos::random_direction_within_radians(
            cx,
            0.0,
            f64::from(horizontal),
            vertical,
            flying_height,
            x_dir,
            z_dir,
            max_radians,
        )?;
        let pos = pos_toward_direction(cx, f64::from(horizontal), direction);
        if random_pos::is_outside_limits(cx.world.as_dyn(), pos)
            || (restrict && !random_pos::is_within_home(cx, pos))
        {
            return None;
        }
        let max_y = cx.world.min_y() + cx.world.height() - 1;
        let pos = random_pos::move_up_out_of_solid(pos, max_y, |p| {
            random_pos::is_solid(cx.world.as_dyn(), p)
        });
        (!random_pos::has_malus(cx, nav, pos)).then_some(pos)
    })
}

/// `AirRandomPos.getPosTowards(mob, h, v, flyingHeight, towardsPos, maxXzRadiansFromDir)`:
/// the air-and-water search, then a water position refused.
pub(crate) fn air_pos_towards(
    cx: &mut MobCtx<'_>,
    nav: &dyn Navigator,
    horizontal: i32,
    vertical: i32,
    flying_height: i32,
    towards: Vec3,
    max_radians: f64,
) -> Option<Vec3> {
    let pos = cx.base().pos;
    let (x_dir, z_dir) = (towards.x - pos.x, towards.z - pos.z);
    let found = air_and_water_pos(
        cx,
        nav,
        horizontal,
        vertical,
        flying_height,
        x_dir,
        z_dir,
        max_radians,
    )?;
    let block = BlockPos::new(floor(found.x), floor(found.y), floor(found.z));
    (!crate::fluids::state::fluid_state(cx.world.state(block)).is_water()).then_some(found)
}

/// `LandRandomPos.generateRandomPosTowardDirection` without the stability check (the hover
/// path checks no navigation).
fn land_candidate(
    cx: &mut MobCtx<'_>,
    _nav: &dyn Navigator,
    h: f64,
    restrict: bool,
    direction: BlockPos,
) -> Option<BlockPos> {
    let pos = pos_toward_direction(cx, h, direction);
    let refused = random_pos::is_outside_limits(cx.world.as_dyn(), pos)
        || (restrict && !random_pos::is_within_home(cx, pos));
    (!refused).then_some(pos)
}

/// `RandomPos.generateRandomPosTowardDirection`'s position part.
fn pos_toward_direction(cx: &mut MobCtx<'_>, xz_dist: f64, direction: BlockPos) -> BlockPos {
    let mut xt = f64::from(direction.x);
    let mut zt = f64::from(direction.z);
    // `if (mob.hasHome() && xzDist > 1.0)`: only then the random offset; no home draws
    // nothing (vanilla 26.3, not the older form that always offset).
    let home = cx.mob().mob.home;
    if let Some((center, _)) = home
        && xz_dist > 1.0
    {
        let (px, pz) = (cx.base().pos.x, cx.base().pos.z);
        if px > f64::from(center.x) {
            xt -= cx.e().next_double() * xz_dist / 2.0;
        } else {
            xt += cx.e().next_double() * xz_dist / 2.0;
        }
        if pz > f64::from(center.z) {
            zt -= cx.e().next_double() * xz_dist / 2.0;
        } else {
            zt += cx.e().next_double() * xz_dist / 2.0;
        }
    }
    let pos = cx.base().pos;
    containing(xt + pos.x, f64::from(direction.y) + pos.y, zt + pos.z)
}

/// `BlockPos.containing(x, y, z)`: the floor of each coordinate.
fn containing(x: f64, y: f64, z: f64) -> BlockPos {
    #[allow(clippy::cast_possible_truncation)] // vanilla's Mth.floor then (int)
    BlockPos::new(floor(x), floor(y), floor(z))
}

/// `RandomPos.generateRandomPos(mob, supplier)`: ten attempts, the best walk-target value.
fn generate_random_pos(
    cx: &mut MobCtx<'_>,
    mut supplier: impl FnMut(&mut MobCtx<'_>) -> Option<BlockPos>,
) -> Option<Vec3> {
    let mut best_weight = f64::NEG_INFINITY;
    let mut best_pos: Option<BlockPos> = None;
    for _ in 0..10 {
        if let Some(pos) = supplier(cx) {
            let weight = f64::from(random_pos::walk_target_value(cx, pos));
            if weight > best_weight {
                best_weight = weight;
                best_pos = Some(pos);
            }
        }
    }
    best_pos.map(|pos| {
        Vec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y),
            f64::from(pos.z) + 0.5,
        )
    })
}

/// `RandomPos.moveUpToAboveSolid(pos, amount, maxY, solidity)`.
fn move_up_to_above_solid(
    cx: &MobCtx<'_>,
    pos: BlockPos,
    above_solid_amount: i32,
    max_y: i32,
) -> BlockPos {
    let solid = |p: BlockPos| random_pos::is_solid(cx.world.as_dyn(), p);
    if above_solid_amount < 0 {
        return pos;
    }
    if !solid(pos) {
        return pos;
    }
    let mut y = pos.y + 1;
    while y <= max_y && solid(BlockPos::new(pos.x, y, pos.z)) {
        y += 1;
    }
    let first_non_solid = y;
    while y <= max_y && y - first_non_solid < above_solid_amount {
        y += 1;
        if solid(BlockPos::new(pos.x, y, pos.z)) {
            y -= 1;
            break;
        }
    }
    BlockPos::new(pos.x, y, pos.z)
}

/// `LandOnOwnersShoulderGoal`: a tamed parrot lands on its owner's shoulder when the owner is
/// close and the ride cooldown allows it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LandOnShoulder {
    /// `isSittingOnShoulder`.
    pub is_sitting_on_shoulder: bool,
}

impl LandOnShoulder {
    /// The goal's flags (none).
    pub fn flags(&self) -> Flags {
        0
    }

    /// `canUse`: the owner is a player who can be sat on, the parrot is not ordered to sit,
    /// and its ride cooldown is over.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(owner) = tame::tame_data(cx.mob.mob()).and_then(|data| data.owner_entity(cx.mob))
        else {
            return false;
        };
        let EntityRef::Player(player) = owner else {
            return false;
        };
        let Some(facts) = cx
            .mob
            .world
            .players()
            .iter()
            .find(|facts| facts.entity_id == player)
            .copied()
        else {
            return false;
        };
        let can_sit = !facts.spectator
            && !facts.creative_flying
            && !in_water(cx.mob, player)
            && !in_powder_snow(cx.mob, player);
        let ordered = tame::tame_data(cx.mob.mob()).is_some_and(|data| data.sitting);
        !ordered && can_sit && shoulder::can_sit_on_shoulder(cx.mob)
    }

    /// `isInterruptable`: not once sitting on the shoulder.
    pub fn is_interruptable(&self) -> bool {
        !self.is_sitting_on_shoulder
    }

    /// `canContinueToUse`: false (a landing ends the goal by the flags).
    pub fn can_continue(&mut self, _cx: &mut AiCx<'_, '_>) -> bool {
        false
    }

    /// `start`.
    pub fn start(&mut self, _cx: &mut AiCx<'_, '_>) {
        self.is_sitting_on_shoulder = false;
    }

    /// `stop`: nothing.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `tick`: once the boxes intersect, the parrot goes on the shoulder.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        if self.is_sitting_on_shoulder || shoulder::is_in_sitting_pose(cx.mob) {
            return;
        }
        if cx.mob.mob().mob.leash.is_some() {
            return;
        }
        let Some(owner) = tame::tame_data(cx.mob.mob()).and_then(|data| data.owner_entity(cx.mob))
        else {
            return;
        };
        let EntityRef::Player(player) = owner else {
            return;
        };
        let Some(facts) = cx
            .mob
            .world
            .players()
            .iter()
            .find(|facts| facts.entity_id == player)
            .copied()
        else {
            return;
        };
        let intersects = boxes_intersect(&cx.mob.base().bounding_box(), &facts.bounding_box);
        if intersects {
            self.is_sitting_on_shoulder = shoulder::set_entity_on_shoulder(cx.mob, player);
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        true
    }
}

/// `AABB.intersects(other)` on the six-element boxes.
fn boxes_intersect(a: &plank_data::shapes::Aabb, b: &plank_data::shapes::Aabb) -> bool {
    a[0] < b[3] && a[3] > b[0] && a[1] < b[4] && a[4] > b[1] && a[2] < b[5] && a[5] > b[2]
}

/// Whether the player entity `player` is in water (the block at its feet).
fn in_water(cx: &MobCtx<'_>, player: i32) -> bool {
    let Some(facts) = cx
        .world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)
    else {
        return false;
    };
    let pos = facts.feet;
    let block = BlockPos::new(floor(pos.x), floor(pos.y), floor(pos.z));
    crate::fluids::state::fluid_state(cx.world.state(block)).is_water()
}

/// Whether the player entity `player` is in powder snow (`isInPowderSnow`, the inside pass's
/// flag on the player facts).
fn in_powder_snow(cx: &MobCtx<'_>, player: i32) -> bool {
    cx.world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)
        .is_some_and(|facts| facts.in_powder_snow)
}

/// `FollowMobGoal`: follows another mob of a different class within `area_size`.
#[derive(Debug, Clone, PartialEq)]
pub struct FollowMob {
    /// `speedModifier`.
    pub speed: f64,
    /// `timeToRecalcPath`.
    pub time_to_recalc_path: i32,
    /// `stopDistance`.
    pub stop_distance: f32,
    /// `areaSize`.
    pub area_size: f32,
    /// `followingMob`.
    pub following: Option<EntityRef>,
    /// The water pathfinding malus before `start`.
    pub old_water_cost: f32,
}

impl FollowMob {
    /// `new FollowMobGoal(mob, speed, stopDistance, areaSize)`.
    pub fn new(speed: f64, stop_distance: f32, area_size: f32) -> Self {
        Self {
            speed,
            time_to_recalc_path: 0,
            stop_distance,
            area_size,
            following: None,
            old_water_cost: 0.0,
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE | LOOK
    }

    /// `canUse`: the first non-invisible mob of a different class in the area.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let bbox = cx.mob.base().bounding_box();
        let r = f64::from(self.area_size);
        let area = [
            bbox[0] - r,
            bbox[1] - r,
            bbox[2] - r,
            bbox[3] + r,
            bbox[4] + r,
            bbox[5] + r,
        ];
        let own_type = cx.mob.type_id();
        let own = cx.mob.id;
        let found = cx
            .mob
            .living_in_of(
                &area,
                &|type_id, is_player| !is_player && type_id != own_type,
                &mut |facts| {
                    !facts.invisible && !matches!(facts.entity, EntityRef::Stored(id) if id == own)
                },
            )
            .into_iter()
            .next();
        if let Some(facts) = found {
            self.following = Some(facts.entity);
            true
        } else {
            false
        }
    }

    /// `canContinueToUse`: still following, the path not done, beyond the stop distance.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(following) = self.following else {
            return false;
        };
        if cx.nav.is_done() {
            return false;
        }
        let Some(facts) = cx.mob.living(following) else {
            return false;
        };
        let dist = dist_sqr(cx.mob.base().pos, facts.pos);
        dist > f64::from(self.stop_distance) * f64::from(self.stop_distance)
    }

    /// `start`: the water malus becomes 0 for the goal.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.time_to_recalc_path = 0;
        self.old_water_cost = cx
            .nav
            .malus(crate::entity::ai::path::types::PathType::Water);
        cx.nav
            .set_malus(crate::entity::ai::path::types::PathType::Water, 0.0);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.following = None;
        cx.nav.stop();
        cx.nav.set_malus(
            crate::entity::ai::path::types::PathType::Water,
            self.old_water_cost,
        );
    }

    /// `tick`: look at the followed mob, then every ten ticks re-path or stop.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(following) = self.following else {
            return;
        };
        if cx.mob.mob().mob.leash.is_some() {
            return;
        }
        let Some(facts) = cx.mob.living(following) else {
            return;
        };
        let max_pitch = crate::entity::mob::kinds::max_head_pitch(cx.mob.mob());
        cx.look
            .set_look_at_entity(cx.mob, following, 10.0, max_pitch);
        self.time_to_recalc_path -= 1;
        if self.time_to_recalc_path > 0 {
            return;
        }
        self.time_to_recalc_path = super::adjusted_tick_delay(false, 10);
        let dist = dist_sqr(cx.mob.base().pos, facts.pos);
        if dist > f64::from(self.stop_distance) * f64::from(self.stop_distance) {
            cx.nav.move_to_entity(cx.mob, following, self.speed);
        } else {
            cx.nav.stop();
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// The squared distance between two positions.
fn dist_sqr(a: Vec3, b: Vec3) -> f64 {
    let (dx, dy, dz) = (a.x - b.x, a.y - b.y, a.z - b.z);
    dx * dx + dy * dy + dz * dz
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support::Harness;
    use crate::world::BlockWorld;

    /// The official tiny-target limit is `2.5000003E-7F` compared as a double, not
    /// the plain double literal (which is larger): a squared gap between the two is no
    /// tiny target, so the tick turns toward it and sets the pace.
    #[test]
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the pace narrows the same way"
    )]
    fn tiny_target_limit_is_the_widened_single_precision_constant() {
        let widened = f64::from(2.500_000_3e-7_f32);
        let plain = 2.500_000_3e-7_f64;
        let span = 5.000_000_29e-4;
        assert!(
            span * span > widened && span * span < plain,
            "{:e}",
            span * span
        );

        let mut h = Harness::new("minecraft:allay", Vec3::new(0.0, 64.0, 0.0));
        let flying_speed = h.mob(|cx| cx.attribute("minecraft:flying_speed"));
        let mut moves = MoveControl::default();
        moves.set_wanted_position(span, 64.0, 0.0, 1.0);
        let (yaw, body) = h.mob(|cx| {
            cx.base_mut().yaw = 12.0;
            flying_move_tick_with(cx, &mut moves, ALLAY_MAX_TURN, true);
            (cx.base().yaw, cx.mob().mob.body)
        });
        assert_eq!(
            yaw.to_bits(),
            rotlerp(12.0, -90.0, 90.0).to_bits(),
            "the heading turns 90 degrees toward -90"
        );
        let pace = flying_speed as f32;
        assert_eq!(body.speed.to_bits(), pace.to_bits());
        assert_eq!(body.zza.to_bits(), pace.to_bits());
        assert_eq!(body.yya.to_bits(), (-pace).to_bits());
    }

    /// The official climb test is `1.0E-5F` compared as a double, not the plain double
    /// literal (which is larger): a gap between the two turns the pitch.
    #[test]
    fn climb_threshold_is_the_widened_single_precision_constant() {
        let widened = f64::from(1.0e-5_f32);
        let plain = 1.0e-5_f64;
        let horizontal = f64::midpoint(widened, plain);
        assert!(horizontal > widened && horizontal < plain);
        let turned = climb_turn(
            0.0,
            5.0e-6,
            horizontal,
            1.0,
            20.0,
            f64::from(std::f32::consts::PI),
        );
        let (pitch, vertical_input) =
            turned.expect("a gap above the widened float turns the pitch");
        assert_ne!(pitch, 0.0);
        assert_eq!(vertical_input, 1.0);
    }

    /// The hover search's candidate is pulled towards the home by two draws, x before z,
    /// and a mob with no home draws nothing.
    #[test]
    fn hover_candidate_is_pulled_home_by_x_then_z_draws() {
        let at = Vec3::new(0.5, 64.0, 0.5);
        for home in [None, Some((BlockPos::new(20, 64, -20), 40))] {
            let mut h = Harness::new("minecraft:allay", at);
            h.world.context().entity_random.set_seed(11);
            let found = h.mob(|cx| {
                cx.mob_mut().mob.home = home;
                let nav = crate::entity::ai::RecordingNavigator::new();
                land_candidate(cx, &nav, 8.0, false, BlockPos::new(2, 1, 2))
            });
            let mut sim = crate::util::java_random::JavaRandom::new(11);
            let (mut x, mut z) = (2.0, 2.0);
            if home.is_some() {
                x += sim.next_double() * 8.0 / 2.0;
                z -= sim.next_double() * 8.0 / 2.0;
            }
            assert_eq!(
                found,
                Some(BlockPos::new(floor(x + 0.5), 65, floor(z + 0.5)))
            );
            assert_eq!(
                h.world.context().entity_random.next_int(1000),
                sim.next_int(1000)
            );
        }
    }
}
