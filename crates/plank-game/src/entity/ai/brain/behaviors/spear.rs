//! `SpearApproach`, `SpearAttack` and `SpearRetreat` (M11c1 PG): a brain mob with a kinetic
//! weapon (a piglin's golden spear) approaches its attack target, charges it with the spear
//! lowered, then retreats; `spear_status` (approach 0, charging 1, retreat 2) passes it from
//! one to the next.
//!
//! - **Approach** (no status): with a target and a kinetic weapon, not using an item, it walks
//!   to the target until within the approach distance, then the status is charging.
//! - **Attack** (charging): it uses the weapon for its damage duration (`spear_engage_time`,
//!   the weapon's delay plus its damage condition's duration), walking at the target and, once
//!   within the in-range radius or arrived, to a point 6 to 7 blocks away
//!   (`LandRandomPos.getPosAway`, 2 farther when riding); then the status is retreat.
//! - **Retreat** (retreat): it flees to a point 9 to 11 blocks away for at most 100 ticks (and
//!   at most 100 ticks of fleeing time), then forgets the status.
//!
//! Every speed is times the root vehicle's `chargeSpeedModifier`
//! ([`charge_speed_modifier`]). The charge and flee points are stored as point trackers.

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ComponentType, ComponentValue};
use plank_types::Vec3;

use super::distance_sqr;
use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorKind, BehaviorNode, Timed};
use crate::entity::ai::brain::memory::{
    Memories, MemoryId, MemoryStatus, MemoryValue, PositionTracker,
};
use crate::entity::mob::MobCtx;
use crate::entity::mob::species::Species;
use crate::entity::{EntityKind, EntityRef};
use crate::interaction::place_context::Hand;

/// `SpearAttack.SpearStatus.APPROACH`.
pub const APPROACH: i32 = 0;
/// `SpearAttack.SpearStatus.CHARGING`.
pub const CHARGING: i32 = 1;
/// `SpearAttack.SpearStatus.RETREAT`.
pub const RETREAT: i32 = 2;
/// `SpearRetreat.MAX_FLEEING_TIME`.
const MAX_FLEEING_TIME: i32 = 100;

fn target(memories: &Memories) -> Option<EntityRef> {
    memories.entity(MemoryId::AttackTarget)
}

/// `ableToAttack`: a target and a main-hand kinetic weapon.
fn able_to_attack(cx: &AiCx<'_, '_>, memories: &Memories) -> bool {
    target(memories).is_some()
        && cx
            .mob
            .mob()
            .mob
            .equipment
            .get(EquipmentSlot::Mainhand)
            .has(ComponentType::KINETIC_WEAPON)
}

fn using_item(cx: &AiCx<'_, '_>) -> bool {
    cx.mob.mob().living.use_state.is_using()
}

fn status(memories: &Memories) -> Option<i32> {
    memories.int(MemoryId::SpearStatus)
}

fn point(memories: &Memories, memory: MemoryId) -> Option<Vec3> {
    match memories.get(memory) {
        Some(MemoryValue::Look(PositionTracker::Point(p))) => Some(*p),
        _ => None,
    }
}

fn set_point(memories: &mut Memories, memory: MemoryId, value: Option<Vec3>) {
    memories.set_optional(
        memory,
        value.map(|p| MemoryValue::Look(PositionTracker::Point(p))),
    );
}

fn look_at(memories: &mut Memories, target: EntityRef) {
    memories.set(
        MemoryId::LookTarget,
        MemoryValue::Look(PositionTracker::Entity(target, true)),
    );
}

/// `chargeSpeedModifier` of the mob's root vehicle: a zombie horse's 1.4, a camel husk's
/// 4.0, else 1 (also for a mob that rides nothing).
pub(crate) fn charge_speed_modifier(mob: &MobCtx<'_>) -> f64 {
    let world = mob.world.as_dyn();
    let root = crate::entity::mob::push::root_vehicle(world, mob.id);
    match world.context_ref().entities.get(root).map(|e| &e.kind) {
        Some(EntityKind::Mob(vehicle)) => match vehicle.species {
            Species::ZombieHorse(_) => f64::from(1.4_f32),
            Species::CamelHusk(_) => 4.0,
            _ => 1.0,
        },
        _ => 1.0,
    }
}

fn mount_distance(cx: &AiCx<'_, '_>) -> f64 {
    if cx.mob.base().vehicle.is_some() {
        2.0
    } else {
        0.0
    }
}

fn land_pos_away(cx: &mut AiCx<'_, '_>, min: f64, max: f64, away: Vec3) -> Option<Vec3> {
    crate::entity::ai::random_pos::land_pos_away(cx.mob, &*cx.nav, (min, max), 7, away)
}

/// `KineticWeapon.computeDamageUseDuration` of the main-hand stack.
fn use_duration(cx: &AiCx<'_, '_>) -> i32 {
    match cx
        .mob
        .mob()
        .mob
        .equipment
        .get(EquipmentSlot::Mainhand)
        .get(ComponentType::KINETIC_WEAPON)
    {
        Some(ComponentValue::KineticWeapon(weapon)) => {
            weapon.delay_ticks
                + weapon
                    .damage_conditions
                    .as_ref()
                    .map_or(0, |condition| condition.max_duration_ticks)
        }
        _ => 0,
    }
}

/// `startUsingItem(MAIN_HAND)`.
fn start_using(cx: &mut AiCx<'_, '_>) {
    let record = cx.mob.mob_mut();
    let stack = record.mob.equipment.get(EquipmentSlot::Mainhand).clone();
    let duration = crate::interaction::item_use::use_duration(&stack).unwrap_or(0);
    record.living.use_state.start(Hand::Main, stack, duration);
}

fn set_aggressive(cx: &mut AiCx<'_, '_>, aggressive: bool) {
    crate::entity::ai::goal::combat::set_aggressive(cx.mob, aggressive);
}

fn timed(kind: BehaviorKind, duration: i32) -> BehaviorNode {
    BehaviorNode::Leaf(Timed::new(kind, duration, duration))
}

// =============================================================================================
// SpearApproach
// =============================================================================================

/// `new SpearApproach(repositioningSpeed, approachDistance)` (see the module documentation).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpearApproach {
    /// `speedModifierWhenRepositioning`.
    pub speed: f64,
    /// `approachDistanceSq`.
    pub approach_distance_sqr: f32,
}

impl SpearApproach {
    /// The node (it never times out).
    pub fn node(speed: f64, approach_distance: f32) -> BehaviorNode {
        timed(
            BehaviorKind::SpearApproach(Self {
                speed,
                approach_distance_sqr: approach_distance * approach_distance,
            }),
            super::NO_TIMEOUT,
        )
    }

    /// `entryCondition`.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[(MemoryId::SpearStatus, MemoryStatus::ValueAbsent)]
    }

    /// `checkExtraStartConditions`.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        able_to_attack(cx, memories) && !using_item(cx)
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        set_aggressive(cx, true);
        memories.set(MemoryId::SpearStatus, MemoryValue::Int(APPROACH));
    }

    /// `canStillUse`.
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        _: i64,
    ) -> bool {
        if !able_to_attack(cx, memories) {
            return false;
        }
        let Some(facts) = target(memories).and_then(|t| cx.mob.living(t)) else {
            return false;
        };
        distance_sqr(cx.mob.base().pos, facts.pos) > f64::from(self.approach_distance_sqr)
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        let Some(target) = target(memories) else {
            return;
        };
        look_at(memories, target);
        let speed = charge_speed_modifier(cx.mob) * self.speed;
        cx.nav.move_to_entity(cx.mob, target, speed);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        cx.nav.stop();
        memories.set(MemoryId::SpearStatus, MemoryValue::Int(CHARGING));
    }
}

// =============================================================================================
// SpearAttack
// =============================================================================================

/// `new SpearAttack(chargingSpeed, repositioningSpeed, targetInRangeRadius)` (see the module
/// documentation).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpearAttack {
    /// `speedModifierWhenCharging`.
    pub charging_speed: f64,
    /// `speedModifierWhenRepositioning`.
    pub repositioning_speed: f64,
    /// `targetInRangeRadiusSq`.
    pub in_range_sqr: f32,
}

impl SpearAttack {
    /// The node (it never times out).
    pub fn node(charging_speed: f64, repositioning_speed: f64, in_range: f32) -> BehaviorNode {
        timed(
            BehaviorKind::SpearAttack(Self {
                charging_speed,
                repositioning_speed,
                in_range_sqr: in_range * in_range,
            }),
            super::NO_TIMEOUT,
        )
    }

    /// `entryCondition`.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[(MemoryId::SpearStatus, MemoryStatus::ValuePresent)]
    }

    /// `checkExtraStartConditions`.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        status(memories).unwrap_or(APPROACH) == CHARGING
            && able_to_attack(cx, memories)
            && !using_item(cx)
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        set_aggressive(cx, true);
        memories.set(
            MemoryId::SpearEngageTime,
            MemoryValue::Int(use_duration(cx)),
        );
        memories.erase(MemoryId::SpearChargePosition);
        start_using(cx);
    }

    /// `canStillUse`.
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        _: i64,
    ) -> bool {
        memories.int(MemoryId::SpearEngageTime).unwrap_or(0) > 0 && able_to_attack(cx, memories)
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        let Some(target) = target(memories) else {
            return;
        };
        let Some(facts) = cx.mob.living(target) else {
            return;
        };
        let dist = distance_sqr(cx.mob.base().pos, facts.pos);
        let mount = mount_distance(cx);
        look_at(memories, target);
        let engage = memories.int(MemoryId::SpearEngageTime).unwrap_or(0) - 1;
        memories.set(MemoryId::SpearEngageTime, MemoryValue::Int(engage));
        let modifier = charge_speed_modifier(cx.mob);
        if let Some(away) = point(memories, MemoryId::SpearChargePosition) {
            let speed = modifier * self.repositioning_speed;
            cx.nav.move_to_pos(cx.mob, away.x, away.y, away.z, speed);
            if cx.nav.is_done() {
                memories.erase(MemoryId::SpearChargePosition);
            }
        } else {
            cx.nav
                .move_to_entity(cx.mob, target, modifier * self.charging_speed);
            if dist < f64::from(self.in_range_sqr) || cx.nav.is_done() {
                let distance = dist.sqrt();
                let away = land_pos_away(
                    cx,
                    6.0 + mount - distance,
                    7.0 + mount - distance,
                    facts.pos,
                );
                set_point(memories, MemoryId::SpearChargePosition, away);
            }
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        cx.nav.stop();
        cx.mob.mob_mut().living.use_state.stop();
        memories.erase(MemoryId::SpearChargePosition);
        memories.erase(MemoryId::SpearEngageTime);
        memories.set(MemoryId::SpearStatus, MemoryValue::Int(RETREAT));
    }
}

// =============================================================================================
// SpearRetreat
// =============================================================================================

/// `new SpearRetreat(repositioningSpeed)` (see the module documentation).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpearRetreat {
    /// `speedModifierWhenRepositioning`.
    pub speed: f64,
}

impl SpearRetreat {
    /// The node (100 ticks at most).
    pub fn node(speed: f64) -> BehaviorNode {
        timed(BehaviorKind::SpearRetreat(Self { speed }), MAX_FLEEING_TIME)
    }

    /// `entryCondition`.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[(MemoryId::SpearStatus, MemoryStatus::ValuePresent)]
    }

    /// `checkExtraStartConditions`: also finds the flee point.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) -> bool {
        if !able_to_attack(cx, memories) || using_item(cx) {
            return false;
        }
        if status(memories).unwrap_or(APPROACH) != RETREAT {
            return false;
        }
        let Some(facts) = target(memories).and_then(|t| cx.mob.living(t)) else {
            return false;
        };
        let distance = distance_sqr(cx.mob.base().pos, facts.pos).sqrt();
        let mount = mount_distance(cx);
        let Some(away) = land_pos_away(
            cx,
            (9.0 + mount - distance).max(0.0),
            (11.0 + mount - distance).max(1.0),
            facts.pos,
        ) else {
            return false;
        };
        set_point(memories, MemoryId::SpearFleeingPosition, Some(away));
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        set_aggressive(cx, true);
        memories.set(MemoryId::SpearFleeingTime, MemoryValue::Int(0));
    }

    /// `canStillUse`.
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        _: i64,
    ) -> bool {
        memories
            .int(MemoryId::SpearFleeingTime)
            .unwrap_or(MAX_FLEEING_TIME)
            < MAX_FLEEING_TIME
            && point(memories, MemoryId::SpearFleeingPosition).is_some()
            && !cx.nav.is_done()
            && able_to_attack(cx, memories)
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        let Some(target) = target(memories) else {
            return;
        };
        look_at(memories, target);
        let time = memories.int(MemoryId::SpearFleeingTime).unwrap_or(0) + 1;
        memories.set(MemoryId::SpearFleeingTime, MemoryValue::Int(time));
        if let Some(away) = point(memories, MemoryId::SpearFleeingPosition) {
            let speed = charge_speed_modifier(cx.mob) * self.speed;
            cx.nav.move_to_pos(cx.mob, away.x, away.y, away.z, speed);
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) {
        cx.nav.stop();
        set_aggressive(cx, false);
        cx.mob.mob_mut().living.use_state.stop();
        memories.erase(MemoryId::SpearFleeingTime);
        memories.erase(MemoryId::SpearFleeingPosition);
        memories.erase(MemoryId::SpearStatus);
    }
}

#[cfg(test)]
mod tests {
    use plank_types::Vec3;

    use super::{SpearApproach, SpearAttack, SpearRetreat, charge_speed_modifier, set_point};
    use crate::entity::EntityRef;
    use crate::entity::ai::NavRequest;
    use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryValue};
    use crate::entity::ai::test_support::Harness;
    use crate::entity::mob::MobCtx;
    use crate::entity::mount;
    use crate::entity::players::NoPlayers;
    use crate::world::memory::MemoryWorld;

    /// `chargeSpeedModifier` of the root vehicle: zombie horse 1.4, camel husk 4.0, else 1.
    #[test]
    fn a_rider_charges_at_its_mounts_speed() {
        for (kind, expected) in [
            ("minecraft:zombie_horse", f64::from(1.4_f32)),
            ("minecraft:camel_husk", 4.0),
            ("minecraft:pig", 1.0),
        ] {
            let mut world = MemoryWorld::new();
            let at = Vec3::new(0.5, 64.0, 0.5);
            let vehicle = world.add_mob(kind, at);
            let rider = world.add_mob("minecraft:zombie", at);
            assert!(mount::mount(&mut world, rider, vehicle));
            let mut players = NoPlayers;
            let cx = MobCtx {
                world: &mut world,
                players: &mut players,
                id: rider,
            };
            let got = charge_speed_modifier(&cx);
            assert!((got - expected).abs() < f64::EPSILON, "{kind}: {got}");
        }
    }

    /// The three behaviors move at the mount's charge speed: approach, charge and flee.
    #[test]
    fn the_spear_behaviors_move_at_the_mounts_speed() {
        let mut h = Harness::new("minecraft:piglin", Vec3::new(0.5, 64.0, 0.5));
        let horse = h
            .world
            .add_mob("minecraft:zombie_horse", Vec3::new(0.5, 64.0, 0.5));
        let id = h.id;
        assert!(mount::mount(&mut h.world, id, horse));
        let target = EntityRef::Stored(
            h.world
                .add_mob("minecraft:villager", Vec3::new(20.5, 64.0, 0.5)),
        );
        let modifier = f64::from(1.4_f32);
        let away = Vec3::new(-4.5, 64.0, 0.5);
        let mut memories = Memories::default();
        for id in [
            MemoryId::AttackTarget,
            MemoryId::LookTarget,
            MemoryId::SpearEngageTime,
            MemoryId::SpearChargePosition,
            MemoryId::SpearFleeingPosition,
            MemoryId::SpearFleeingTime,
        ] {
            memories.register(id);
        }
        memories.set(MemoryId::AttackTarget, MemoryValue::Entity(target));

        let mut approach = SpearApproach {
            speed: 0.5,
            approach_distance_sqr: 4.0,
        };
        h.run(|cx| approach.tick(cx, &mut memories, 0));
        let mut attack = SpearAttack {
            charging_speed: 1.0,
            repositioning_speed: 0.5,
            in_range_sqr: 4.0,
        };
        h.run(|cx| attack.tick(cx, &mut memories, 0));
        set_point(&mut memories, MemoryId::SpearFleeingPosition, Some(away));
        let mut retreat = SpearRetreat { speed: 0.5 };
        h.run(|cx| retreat.tick(cx, &mut memories, 0));

        assert_eq!(
            h.nav.requests,
            [
                NavRequest::MoveToEntity {
                    target,
                    speed: modifier * 0.5
                },
                NavRequest::MoveToEntity {
                    target,
                    speed: modifier
                },
                NavRequest::MoveToPos {
                    x: away.x,
                    y: away.y,
                    z: away.z,
                    speed: modifier * 0.5
                },
            ]
        );
    }
}
