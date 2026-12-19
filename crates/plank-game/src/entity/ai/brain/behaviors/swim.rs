//! `Swim` (M11a design §5 BH): jump in deep water or lava.

use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorKind, BehaviorNode, DEFAULT_DURATION};
use crate::entity::ai::brain::behaviors::memory_ops::MobPredicate;
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryStatus};

use crate::entity::physics::fluid::update_body;
use crate::entity::physics::inside::ContactBody;
use crate::living::travel::FLUID_JUMP_THRESHOLD;

/// `Swim(chance)`: runs while the mob floats deeper than its fluid jump threshold in water
/// (`#minecraft:entity_floatable`) or touches lava, and jumps with probability `chance`
/// (an `E.nextFloat()`) every tick.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Swim {
    /// The jump chance per tick.
    pub chance: f32,
    /// An extra start condition (M11c2 CK: a creaking only swims while it may move).
    pub condition: Option<MobPredicate>,
}

impl Swim {
    /// `new Swim(chance)`.
    pub const fn new(chance: f32) -> Self {
        Self {
            chance,
            condition: None,
        }
    }

    /// The node: a leaf with the default duration (60 ticks; it is restarted at once).
    pub const fn node(chance: f32) -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::Swim(Self::new(chance)),
            DEFAULT_DURATION,
            DEFAULT_DURATION,
        )
    }

    /// The node of a swim that only starts while `condition` holds.
    pub const fn node_if(chance: f32, condition: MobPredicate) -> BehaviorNode {
        BehaviorNode::leaf(
            BehaviorKind::Swim(Self {
                chance,
                condition: Some(condition),
            }),
            DEFAULT_DURATION,
            DEFAULT_DURATION,
        )
    }

    /// The behavior's memory requirements: none.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[]
    }

    /// `checkExtraStartConditions`: deeper in water than the jump threshold, or in lava.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        self.condition
            .is_none_or(|condition| condition.test(cx, memories))
            && should_swim(cx)
    }

    /// `start`: nothing.
    pub fn start(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}

    /// `canStillUse`: the start conditions.
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        _: i64,
    ) -> bool {
        self.condition
            .is_none_or(|condition| condition.test(cx, memories))
            && should_swim(cx)
    }

    /// `tick`: jumps when `E.nextFloat() < chance`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {
        if cx.mob.e().next_float() < self.chance {
            cx.jump.jump();
        }
    }

    /// `stop`: nothing.
    pub fn stop(&mut self, _: &mut AiCx<'_, '_>, _: &mut Memories, _: i64) {}
}

/// `isInFluidDeeperThan(getFluidJumpThreshold(), ENTITY_FLOATABLE) || isInLava()`. The
/// fluid heights are read again from the blocks around the mob (the mob has not moved since
/// its base tick measured them); a mob in its first tick is never in lava.
pub fn should_swim(cx: &mut AiCx<'_, '_>) -> bool {
    let id = cx.mob.id;
    let Some(mut body) = ContactBody::of_stored(&*cx.mob.world, id) else {
        return false;
    };
    let first_tick = body.tick_count <= 1;
    // `first_tick = true`: measures without a splash; the body is a copy and is dropped.
    let heights = update_body(cx.mob.world, &mut body, true);
    let mob = cx.mob.mob();
    let (_, _, eye) = crate::entity::mob::scaled_dimensions(
        cx.mob.type_id(),
        &mob.species,
        mob.is_baby(),
        crate::entity::mob::scale_of(mob),
    );
    let threshold = if f64::from(eye) < FLUID_JUMP_THRESHOLD {
        0.0
    } else {
        FLUID_JUMP_THRESHOLD
    };
    heights.water > threshold || (!first_tick && heights.lava > 0.0)
}
