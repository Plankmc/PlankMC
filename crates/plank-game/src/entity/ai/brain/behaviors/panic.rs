//! `AnimalPanic` with `PANIC_ENVIRONMENTAL_CAUSES` (M11a design §5 BH).

use plank_types::{BlockPos, Vec3};

use super::{bottom_center, walk_to_point};
use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorKind, BehaviorNode};
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryStatus, MemoryValue};
use crate::entity::ai::random_pos;
use crate::entity::physics::inside::ContactBody;

/// `AnimalPanic`'s duration bounds (`PANIC_MIN_DURATION`, `PANIC_MAX_DURATION`).
pub const PANIC_DURATION: (i32, i32) = (100, 120);

/// Which damage types make the mob panic.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PanicCauses {
    /// `#minecraft:panic_causes` (the default).
    #[default]
    All,
    /// `#minecraft:panic_environmental_causes` (the armadillo).
    Environmental,
}

impl PanicCauses {
    /// The damage type tag.
    pub const fn tag(self) -> &'static str {
        match self {
            Self::All => "minecraft:panic_causes",
            Self::Environmental => "minecraft:panic_environmental_causes",
        }
    }
}

/// `AnimalPanic(speed, causes)` on land (`LandRandomPos.getPos(mob, 5, 4)`): starts when the
/// last damage (`HURT_BY`) is a panic cause or `IS_PANICKING` is set, runs 100 to 120 ticks
/// and, whenever the navigation is done, walks to a random spot (or to water nearby while
/// burning).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AnimalPanic {
    /// The walk speed modifier.
    pub speed: f32,
    /// The damage types that start it.
    pub causes: PanicCauses,
    /// The sniffer's `start` override: reset its sniffing before panicking.
    pub reset_sniffing: bool,
}

const ENTRY: &[(MemoryId, MemoryStatus)] = &[
    (MemoryId::IsPanicking, MemoryStatus::Registered),
    (MemoryId::HurtBy, MemoryStatus::Registered),
];

impl AnimalPanic {
    /// `new AnimalPanic(speed, causes)`.
    pub const fn new(speed: f32, causes: PanicCauses) -> Self {
        Self {
            speed,
            causes,
            reset_sniffing: false,
        }
    }

    /// The sniffer's panic: `start` also resets its sniffing.
    #[must_use]
    pub const fn with_reset_sniffing(mut self) -> Self {
        self.reset_sniffing = true;
        self
    }

    /// The node of `behavior`.
    pub const fn node_with(behavior: Self) -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::AnimalPanic(behavior),
            PANIC_DURATION.0,
            PANIC_DURATION.1,
        )
    }

    /// The node: a leaf lasting 100 to 120 ticks.
    pub const fn node(speed: f32, causes: PanicCauses) -> BehaviorNode {
        Self::node_with(Self::new(speed, causes))
    }

    /// The behavior's memory requirements: `IS_PANICKING` and `HURT_BY` registered.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        ENTRY
    }

    /// `checkExtraStartConditions`: `HURT_BY` holds a damage of the cause tag, or
    /// `IS_PANICKING` is set.
    pub fn check_extra_start_conditions(
        &mut self,
        _: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        let hurt = matches!(
            memories.get(MemoryId::HurtBy),
            Some(MemoryValue::Damage(source)) if source.is_tagged(self.causes.tag())
        );
        hurt || memories.has(MemoryId::IsPanicking)
    }

    /// `start`: sets `IS_PANICKING`, forgets the walk target and stops the navigation. The
    /// armadillo's `ArmadilloPanic` rolls out first, the sniffer's resets its sniffing.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        if self.reset_sniffing {
            crate::entity::mob::kinds::sniffer::reset_sniffing(cx, memories);
        }
        crate::entity::mob::kinds::armadillo::roll_out(cx.mob);
        memories.set(MemoryId::IsPanicking, MemoryValue::Bool(true));
        memories.erase(MemoryId::WalkTarget);
        cx.nav.stop();
    }

    /// `canStillUse`: always (it ends with its duration).
    pub fn can_still_use(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) -> bool {
        true
    }

    /// `tick`: when the navigation is done, a new walk target (close enough 0) at the panic
    /// position, if one is found.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        if !cx.nav.is_done() {
            return;
        }
        if let Some(pos) = panic_pos(cx) {
            memories.set(MemoryId::WalkTarget, walk_to_point(pos, self.speed, 0));
        }
    }

    /// `stop`: forgets `IS_PANICKING`.
    pub fn stop(&mut self, _: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        memories.erase(MemoryId::IsPanicking);
    }
}

/// `getPanicPos`: the bottom centre of water nearby while burning, else
/// `LandRandomPos.getPos(mob, 5, 4)`.
fn panic_pos(cx: &mut AiCx<'_, '_>) -> Option<Vec3> {
    let body = ContactBody::of_stored(&*cx.mob.world, cx.mob.id)?;
    if body.is_on_fire()
        && let Some(water) = look_for_water(cx, body.width)
    {
        return Some(bottom_center(water));
    }
    random_pos::land_pos(cx.mob, &*cx.nav, 5, 4)
}

/// `lookForWater`: nothing when the mob's own block has a collision shape; else the first
/// water block (`#minecraft:water` fluid) within manhattan distance 5 horizontally and 1
/// vertically in vanilla's scan order. A mob two blocks wide also needs water south, east and
/// south-east of it.
fn look_for_water(cx: &AiCx<'_, '_>, width: f32) -> Option<BlockPos> {
    let world = &*cx.mob.world;
    let origin = cx.mob.base().block_pos();
    if !crate::blocks::support::collision_shape(world.state(origin)).is_empty() {
        return None;
    }
    let is_water = |pos: BlockPos| crate::fluids::state::fluid_state(world.state(pos)).is_water();
    // `Mth.ceil(width) == 2`.
    let wide = width > 1.0 && width <= 2.0;
    manhattan_box(origin, 5, 1, 5).into_iter().find(|&pos| {
        is_water(pos)
            && (!wide
                || (is_water(BlockPos::new(pos.x, pos.y, pos.z + 1))
                    && is_water(BlockPos::new(pos.x + 1, pos.y, pos.z))
                    && is_water(BlockPos::new(pos.x + 1, pos.y, pos.z + 1))))
    })
}

/// `BlockPos.withinBoxByManhattanDistance(origin, rx, ry, rz)` in vanilla's order: by
/// manhattan depth from 0 to `rx + ry + rz`; within a depth x from `-min(rx, d)` up, then y
/// from `-min(ry, d - |x|)` up, then `z = d - |x| - |y|` (when within `rz`) followed by its
/// mirror `-z` when non-zero.
pub fn manhattan_box(origin: BlockPos, rx: i32, ry: i32, rz: i32) -> Vec<BlockPos> {
    let mut out = Vec::new();
    for depth in 0..=rx + ry + rz {
        let max_x = rx.min(depth);
        for x in -max_x..=max_x {
            let max_y = ry.min(depth - x.abs());
            for y in -max_y..=max_y {
                let z = depth - x.abs() - y.abs();
                if z <= rz {
                    out.push(BlockPos::new(origin.x + x, origin.y + y, origin.z + z));
                    if z != 0 {
                        out.push(BlockPos::new(origin.x + x, origin.y + y, origin.z - z));
                    }
                }
            }
        }
    }
    out
}
