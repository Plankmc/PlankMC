//! The happy ghast's own goals (M11d HG): the still-gated float goal and the
//! non-pathfinder temptation goal, with the Java names the trace oracle pins.

use plank_types::Vec3;

use crate::entity::ai::AiCx;
use crate::entity::ai::goal::animal::TemptGoal;
use crate::entity::ai::goal::movement::FloatGoal;
use crate::entity::ai::goal::{Flags, JUMP, LOOK, MOVE};
use crate::entity::mob::MobCtx;
use crate::entity::mob::kinds::happy_ghast::{WANDER_GROUND_DISTANCE, is_on_still_timeout};

/// The happy ghast's goals.
#[derive(Debug, Clone, PartialEq)]
pub enum HappyGhastGoal {
    /// `HappyGhast.HappyGhastFloatGoal`: `FloatGoal`, skipped while the ghast stays still.
    Float(FloatGoal),
    /// `TemptGoal.ForNonPathfinders`.
    Tempt(TemptGoal),
    /// `RandomFloatAroundGoal(this, 16)`.
    FloatAround(RandomFloatAround),
}

impl HappyGhastGoal {
    /// Every goal of the enum, in declaration order (the seam tests).
    pub fn all() -> Vec<Self> {
        vec![
            Self::Float(FloatGoal::default()),
            Self::Tempt(TemptGoal::default()),
            Self::FloatAround(RandomFloatAround),
        ]
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::Float(_) => JUMP,
            Self::Tempt(_) => MOVE | LOOK,
            Self::FloatAround(_) => MOVE,
        }
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::Float(_) => "HappyGhastFloatGoal",
            Self::Tempt(_) => "ForNonPathfinders",
            Self::FloatAround(_) => "RandomFloatAroundGoal",
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Float(goal) => !is_on_still_timeout(cx.mob.mob()) && goal.can_use(cx),
            Self::Tempt(goal) => goal.can_use(cx),
            Self::FloatAround(_) => RandomFloatAround::can_use(cx),
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::Float(goal) => goal.can_continue(cx),
            Self::Tempt(goal) => goal.can_continue(cx),
            Self::FloatAround(_) => false,
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        match self {
            Self::Float(goal) => goal.is_interruptable(),
            Self::Tempt(goal) => goal.is_interruptable(),
            Self::FloatAround(_) => true,
        }
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Float(goal) => goal.start(cx),
            Self::Tempt(goal) => goal.start(cx),
            Self::FloatAround(_) => {
                let to = suitable_fly_to_position(cx.mob, WANDER_GROUND_DISTANCE);
                cx.moves.set_wanted_position(to.x, to.y, to.z, 1.0);
            }
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Float(goal) => goal.stop(cx),
            Self::Tempt(goal) => goal.stop(cx),
            Self::FloatAround(_) => {}
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::Float(goal) => goal.tick(cx),
            Self::Tempt(goal) => goal.tick(cx),
            Self::FloatAround(_) => {}
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        match self {
            Self::Float(goal) => goal.requires_update_every_tick(),
            Self::Tempt(goal) => goal.requires_update_every_tick(),
            Self::FloatAround(_) => false,
        }
    }
}

/// `Ghast.RandomFloatAroundGoal` over [`WANDER_GROUND_DISTANCE`] blocks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RandomFloatAround;

impl RandomFloatAround {
    /// `canUse`: no wanted position, or one closer than 1 or farther than 60 blocks.
    fn can_use(cx: &mut AiCx<'_, '_>) -> bool {
        if !cx.moves.has_wanted() {
            return true;
        }
        let pos = cx.mob.base().pos;
        let wanted = cx.moves.wanted;
        let (dx, dy, dz) = (wanted.x - pos.x, wanted.y - pos.y, wanted.z - pos.z);
        let distance = dx * dx + dy * dy + dz * dz;
        distance < 1.0 || distance > 3600.0
    }
}

/// `getSuitableFlyToPosition(mob, distanceToBlocks)`: the first of up to 64 random points the
/// home accepts and `isGoodTarget` likes (three `E` floats each); after that the last point,
/// drawn again only when the last attempt was refused by the home; then a point under the
/// terrain is mirrored above the mob's height over it.
fn suitable_fly_to_position(cx: &mut MobCtx<'_>, distance_to_blocks: i32) -> Vec3 {
    let center = cx.base().pos;
    let has_home = cx.mob().mob.home.is_some_and(|(_, radius)| radius != -1);
    let mut result = None;
    for _ in 0..64 {
        let point = random_position(cx, center);
        let inside = !has_home
            || crate::entity::ai::goal::target::within_home(
                cx,
                crate::entity::ai::goal::target::block_of(point),
            );
        let accepted = inside && is_good_target(cx, point, distance_to_blocks);
        result = Some(point);
        if accepted {
            return adjust_to_terrain(cx, center, point);
        }
    }
    let point = match result {
        Some(point) => point,
        None => random_position(cx, center),
    };
    adjust_to_terrain(cx, center, point)
}

/// `isGoodTarget(target, distanceToBlocks)`: the target's block is air and some direction has
/// a non-air block within `distanceToBlocks` (so the point is not in open sky).
fn is_good_target(cx: &MobCtx<'_>, target: Vec3, distance_to_blocks: i32) -> bool {
    if distance_to_blocks <= 0 {
        return true;
    }
    let pos = crate::entity::ai::goal::target::block_of(target);
    if !plank_data::blocks::is_air(cx.world.state(pos)) {
        return false;
    }
    for dir in crate::world::Direction::ALL {
        let step = crate::world::relative(plank_types::BlockPos::new(0, 0, 0), dir);
        for i in 1..distance_to_blocks {
            let offset = plank_types::BlockPos::new(
                pos.x + step.x * i,
                pos.y + step.y * i,
                pos.z + step.z * i,
            );
            if !plank_data::blocks::is_air(cx.world.state(offset)) {
                return true;
            }
        }
    }
    false
}

/// `chooseRandomPosition`: ±16 blocks on each axis (three `E` floats).
fn random_position(cx: &mut MobCtx<'_>, center: Vec3) -> Vec3 {
    let mut axis = |from: f64| {
        let offset = (cx.e().next_float() * 2.0 - 1.0) * 16.0;
        from + f64::from(offset)
    };
    let x = axis(center.x);
    let y = axis(center.y);
    let z = axis(center.z);
    Vec3::new(x, y, z)
}

/// The tail of `getSuitableFlyToPosition`: under the motion-blocking height (above the world's
/// floor) the point's height is mirrored below the mob's.
fn adjust_to_terrain(cx: &MobCtx<'_>, center: Vec3, point: Vec3) -> Vec3 {
    let block = crate::entity::ai::goal::target::block_of(point);
    let height = crate::world::weather::motion_blocking_height(cx.world.as_dyn(), block.x, block.z);
    if height < block.y && height > cx.world.min_y() {
        Vec3::new(point.x, center.y - (center.y - point.y).abs(), point.z)
    } else {
        point
    }
}
