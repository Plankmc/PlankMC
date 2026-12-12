//! `RandomStroll` (M11a design §5 BH).

use plank_types::Vec3;

use super::{containing, walk_to_point};
use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorNode, OneShotKind};
use crate::entity::ai::brain::memory::{Access, Memories, MemoryId};
use crate::entity::ai::path::types::{PathMode, is_pathfindable};
use crate::entity::ai::random_pos;

/// Which position search a stroll uses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StrollMode {
    /// `stroll(speed)`: `LandRandomPos`.
    #[default]
    Land,
    /// `swim(speed)`: the tiered swimmable position search.
    Swim,
    /// `fly(speed)`: `AirAndWaterRandomPos` toward the view direction (M11d AL).
    Fly,
}

/// `RandomStroll.stroll(speed[, mayStrollFromWater])`, `stroll(speed, h, v)` on land and
/// `swim(speed)` (a one-shot): with no walk target, sets one (close enough 0) at the searched
/// position, or erases it when none is found; it succeeds either way. Without
/// `may_stroll_from_water` a land stroll fails while the mob is in water; a swim stroll only
/// runs in water.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RandomStroll {
    /// The speed modifier.
    pub speed: f32,
    /// The horizontal range (10 by default).
    pub horizontal: i32,
    /// The vertical range (7 by default).
    pub vertical: i32,
    /// `mayStrollFromWater` (true by default).
    pub may_stroll_from_water: bool,
    /// The position search.
    pub mode: StrollMode,
}

const STROLL: &[Access] = &[Access::Absent(MemoryId::WalkTarget)];

impl RandomStroll {
    /// `RandomStroll.stroll(speed)`: ranges 10 and 7, may stroll from water.
    pub const fn new(speed: f32) -> Self {
        Self {
            speed,
            horizontal: 10,
            vertical: 7,
            may_stroll_from_water: true,
            mode: StrollMode::Land,
        }
    }

    /// `RandomStroll.fly(speed)`: `AirAndWaterRandomPos` (10, 7, -2) toward the view
    /// direction.
    pub const fn fly(speed: f32) -> Self {
        Self {
            speed,
            horizontal: 10,
            vertical: 7,
            may_stroll_from_water: true,
            mode: StrollMode::Fly,
        }
    }

    /// `RandomStroll.swim(speed)`: the tiered swimmable search, only in water.
    pub const fn swim(speed: f32) -> Self {
        Self {
            speed,
            horizontal: 10,
            vertical: 7,
            may_stroll_from_water: true,
            mode: StrollMode::Swim,
        }
    }

    /// The node of `RandomStroll.stroll(speed)`.
    pub const fn node(speed: f32) -> BehaviorNode {
        Self::node_with(Self::new(speed))
    }

    /// The node of `RandomStroll.swim(speed)`.
    pub const fn swim_node(speed: f32) -> BehaviorNode {
        Self::node_with(Self::swim(speed))
    }

    /// The node of `RandomStroll.fly(speed)`.
    pub const fn fly_node(speed: f32) -> BehaviorNode {
        Self::node_with(Self::fly(speed))
    }

    /// The node of `behavior`.
    pub const fn node_with(behavior: Self) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::RandomStroll(behavior))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(STROLL) {
            return false;
        }
        let in_water = cx.mob.base().physics.in_water;
        let pos = match self.mode {
            StrollMode::Land => {
                if !self.may_stroll_from_water && in_water {
                    return false;
                }
                random_pos::land_pos(cx.mob, &*cx.nav, self.horizontal, self.vertical)
            }
            StrollMode::Swim => {
                if !in_water {
                    return false;
                }
                swim_pos(cx.mob, &*cx.nav)
            }
            StrollMode::Fly => {
                let view =
                    crate::interaction::clip::view_vector(cx.mob.base().pitch, cx.mob.base().yaw);
                crate::entity::ai::goal::flying::air_and_water_pos(
                    cx.mob,
                    &*cx.nav,
                    self.horizontal,
                    self.vertical,
                    -2,
                    view.x,
                    view.z,
                    f64::from(std::f32::consts::FRAC_PI_2),
                )
            }
        };
        memories.set_optional(
            MemoryId::WalkTarget,
            pos.map(|pos| walk_to_point(pos, self.speed, 0)),
        );
        true
    }
}

/// `SWIM_XY_DISTANCE_TIERS`.
const SWIM_TIERS: [(i32, i32); 6] = [(1, 1), (3, 3), (5, 5), (6, 5), (7, 7), (10, 7)];

/// `RandomStroll.getTargetSwimPos`: the last tier that found a water position, each tier
/// searched from the previous fallback's direction.
fn swim_pos(
    cx: &mut crate::entity::mob::MobCtx<'_>,
    nav: &dyn crate::entity::ai::Navigator,
) -> Option<Vec3> {
    let mut fallback: Option<Vec3> = None;
    let mut target = None;
    for (horizontal, vertical) in SWIM_TIERS {
        target = match fallback {
            None => swimmable_pos(cx, nav, horizontal, vertical),
            Some(fallback) => {
                let pos = cx.base().pos;
                let (dx, dy, dz) = (fallback.x - pos.x, fallback.y - pos.y, fallback.z - pos.z);
                let length = (dx * dx + dy * dy + dz * dz).sqrt();
                (length > 0.0).then(|| {
                    Vec3::new(
                        pos.x + dx / length * f64::from(horizontal),
                        pos.y + dy / length * f64::from(vertical),
                        pos.z + dz / length * f64::from(horizontal),
                    )
                })
            }
        };
        let restrict = random_pos::mob_restricted(cx, f64::from(horizontal));
        let refused = match target {
            None => true,
            Some(target) => {
                let block = containing(target);
                crate::fluids::state::fluid_at(cx.world.as_dyn(), block).is_empty()
                    || random_pos::is_outside_limits(cx.world.as_dyn(), block)
                    || (restrict && !random_pos::is_within_home(cx, block))
            }
        };
        if refused {
            return fallback;
        }
        fallback = target;
    }
    target
}

/// `BehaviorUtils.getRandomSwimmablePos`: up to 10 `DefaultRandomPos` draws until the block at
/// the position is pathfindable in water.
fn swimmable_pos(
    cx: &mut crate::entity::mob::MobCtx<'_>,
    nav: &dyn crate::entity::ai::Navigator,
    horizontal: i32,
    vertical: i32,
) -> Option<Vec3> {
    let mut target = random_pos::default_pos(cx, nav, horizontal, vertical);
    let mut count = 0;
    while let Some(pos) = target {
        if is_pathfindable(cx.world.state(containing(pos)), PathMode::Water) || count >= 10 {
            break;
        }
        count += 1;
        target = random_pos::default_pos(cx, nav, horizontal, vertical);
    }
    target
}
