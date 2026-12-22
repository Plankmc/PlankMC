//! Look goals (M11a design §5 GL, A5): `LookAtPlayerGoal` and `RandomLookAroundGoal`.

use plank_types::Vec3;

use super::target::{EntityClass, dist_sqr, inflate, players};
use super::{Flags, LOOK, MOVE, adjusted_tick_delay};
use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::ai::targeting::TargetingConditions;

/// `LookAtPlayerGoal`: now and then looks at the nearest entity of a class (a player by
/// default) for a while.
#[derive(Debug, Clone, PartialEq)]
pub struct LookAtPlayerGoal {
    /// `lookAtType`.
    pub class: EntityClass,
    /// `lookDistance`.
    pub look_distance: f32,
    /// `probability` (0.02).
    pub probability: f32,
    /// `onlyHorizontal`.
    pub only_horizontal: bool,
    /// `lookAt`.
    pub look_at: Option<EntityRef>,
    /// `lookTime`.
    pub look_time: i32,
}

impl Default for LookAtPlayerGoal {
    fn default() -> Self {
        Self::new(EntityClass::Player, 8.0)
    }
}

impl LookAtPlayerGoal {
    /// `new LookAtPlayerGoal(mob, type, lookDistance)` (probability 0.02).
    pub fn new(class: EntityClass, look_distance: f32) -> Self {
        Self::with(class, look_distance, 0.02, false)
    }

    /// `new LookAtPlayerGoal(mob, type, lookDistance, probability, onlyHorizontal)`.
    pub fn with(
        class: EntityClass,
        look_distance: f32,
        probability: f32,
        only_horizontal: bool,
    ) -> Self {
        Self {
            class,
            look_distance,
            probability,
            only_horizontal,
            look_at: None,
            look_time: 0,
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        LOOK
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "LookAtPlayerGoal"
    }

    /// `canUse`: `E.nextFloat() >= probability` fails; the target is taken first and then
    /// overwritten by the search (vanilla's order): the nearest player (join order) or entity
    /// of the class in the box (distance, ±3), non-combat conditions within the distance,
    /// measured from the mob's (x, eye y, z).
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        // The probability roll is drawn first; everything else follows it.
        if cx.mob.e().next_float() >= self.probability {
            return false;
        }
        // The current target seeds the field; the search below then
        // overwrites it with whatever it finds.
        self.look_at = cx.mob.target().or(self.look_at);
        let sight_range = f64::from(self.look_distance);
        let viewer_conditions = TargetingConditions::non_combat().range(sight_range);
        let mob_pos = cx.mob.base().pos;
        let viewpoint = Vec3::new(mob_pos.x, cx.mob.eye_pos().y, mob_pos.z);
        let possible_subjects = if self.class == EntityClass::Player {
            players(cx.mob)
        } else {
            let search_area = inflate(cx.mob.base().bounding_box(), sight_range, 3.0, sight_range);
            let wanted_class = self.class;
            cx.mob.living_in(&search_area, &mut |facts| {
                wanted_class.matches(facts.type_id)
            })
        };
        let viewed = super::target::nearest(cx, &possible_subjects, &viewer_conditions, viewpoint)
            .map(|found| found.entity);
        self.look_at = viewed;
        self.look_at.is_some()
    }

    /// `canContinueToUse`: the entity alive, within the distance, and look time left.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(facts) = self.look_at.and_then(|entity| cx.mob.living(entity)) else {
            return false;
        };
        if !facts.alive {
            return false;
        }
        let distance = f64::from(self.look_distance);
        if dist_sqr(cx.mob.base().pos, facts.pos) > distance * distance {
            return false;
        }
        self.look_time > 0
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: look time `adjustedTickDelay(40 + E.nextInt(40))`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let time = 40 + cx.mob.e().next_int(40);
        self.look_time = adjusted_tick_delay(self.requires_update_every_tick(), time);
    }

    /// `stop`.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {
        self.look_at = None;
    }

    /// `tick`: looks at the entity's eyes (or at the mob's eye height when only
    /// horizontal) while it lives, counting the look time down.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(facts) = self.look_at.and_then(|entity| cx.mob.living(entity)) else {
            return;
        };
        if !facts.alive {
            return;
        }
        let y = if self.only_horizontal {
            cx.mob.eye_pos().y
        } else {
            facts.eye_pos.y
        };
        // `setLookAt(x, y, z)`: the mob's head speed and `getMaxHeadXRot` (M11c1 GS).
        let x_max = crate::entity::mob::kinds::max_head_pitch(cx.mob.mob());
        cx.look.set_look_at(
            facts.pos.x,
            y,
            facts.pos.z,
            crate::entity::ai::control::DEFAULT_HEAD_ROT_SPEED,
            x_max,
        );
        self.look_time -= 1;
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `RandomLookAroundGoal`: now and then looks in a random direction for 20 to 39 ticks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RandomLookAroundGoal {
    /// `relX`.
    pub rel_x: f64,
    /// `relZ`.
    pub rel_z: f64,
    /// `lookTime`.
    pub look_time: i32,
}

impl RandomLookAroundGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        MOVE | LOOK
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "RandomLookAroundGoal"
    }

    /// `canUse`: `E.nextFloat() < 0.02`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        cx.mob.e().next_float() < 0.02
    }

    /// `canContinueToUse`: look time not below 0.
    pub fn can_continue(&mut self, _cx: &mut AiCx<'_, '_>) -> bool {
        self.look_time >= 0
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the angle `2π × E.nextDouble()`, then the time `20 + E.nextInt(20)`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let angle = std::f64::consts::TAU * cx.mob.e().next_double();
        self.rel_x = angle.cos();
        self.rel_z = angle.sin();
        self.look_time = 20 + cx.mob.e().next_int(20);
    }

    /// `stop`.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `tick`: counts down and looks at the offset at eye height.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.look_time -= 1;
        let pos = cx.mob.base().pos;
        let eye = cx.mob.eye_pos().y;
        let x_max = crate::entity::mob::kinds::max_head_pitch(cx.mob.mob());
        cx.look.set_look_at(
            pos.x + self.rel_x,
            eye,
            pos.z + self.rel_z,
            crate::entity::ai::control::DEFAULT_HEAD_ROT_SPEED,
            x_max,
        );
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        true
    }
}

#[cfg(test)]
#[path = "look_tests.rs"]
mod tests;
