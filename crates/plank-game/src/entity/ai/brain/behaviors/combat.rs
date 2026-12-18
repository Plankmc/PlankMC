//! The shared combat behaviors (M11c1 SK, decision L8: implemented), one-shots of every
//! fighting brain mob (hoglins, zoglins, piglins, brutes, the zombie nautilus):
//! `StartAttacking`, `StopAttackingIfTargetInvalid`, `MeleeAttack` and
//! `SetWalkTargetFromAttackTargetIfTargetOutOfReach`.
//!
//! The vanilla lambdas (a target finder, a start condition, a stop condition, a target-erased
//! callback, a speed function) are plain function pointers, so the behaviors stay data.
//! Paper's `EntityTargetEvent` runs through the `entity.target` hook as for the goals:
//!
//! - **`StartAttacking`**: the event with the found target (`CLOSEST_PLAYER` for a player,
//!   else `CLOSEST_ENTITY`); a cancel fails the one-shot, no target erases the attack target
//!   and succeeds, another target is attacked instead.
//! - **`StopAttackingIfTargetInvalid`**: the event with no target and the reason of the first
//!   failed check (`TARGET_INVALID` when the mob cannot attack it, `FORGOT_TARGET` when tired,
//!   `TARGET_DIED`, `TARGET_OTHER_LEVEL`); a cancel fails the one-shot and keeps the target, a
//!   target set by the hook replaces it.
//!
//! None of the four draws from a random of its own; `MeleeAttack`'s hit makes the hit's draws.
//! Its swing is an outbox event, as in `MeleeAttackGoal`.

use plank_items::components::equippable::EquipmentSlot;

use super::super::behavior::{BehaviorNode, OneShotKind};
use super::super::memory::{Access, Memories, MemoryId, MemoryValue, PositionTracker, WalkTarget};
use super::distance_sqr;
use crate::entity::EntityRef;
use crate::entity::ai::goal::combat::within_melee_range;
use crate::entity::ai::{AiCx, LivingFacts};
use crate::entity::mob::kinds;
use crate::hooks::{Decision, EntityTarget, TargetReason};

/// `StopAttackingIfTargetInvalid.TIMEOUT_TO_GET_WITHIN_ATTACK_RANGE`.
pub const TIMEOUT_TO_GET_WITHIN_ATTACK_RANGE: i64 = 200;

/// `SetWalkTargetFromAttackTargetIfTargetOutOfReach.PROJECTILE_ATTACK_RANGE_BUFFER`.
pub const PROJECTILE_ATTACK_RANGE_BUFFER: i32 = 1;

macro_rules! fn_ref {
    ($(#[$doc:meta])* $name:ident, $ty:ty) => {
        $(#[$doc])*
        #[derive(Clone, Copy)]
        pub struct $name(pub $ty);

        impl PartialEq for $name {
            fn eq(&self, other: &Self) -> bool {
                std::ptr::fn_addr_eq(self.0, other.0)
            }
        }

        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(stringify!($name))
            }
        }
    };
}

fn_ref!(
    /// `StartAttacking.TargetFinder`: the target to attack, if any.
    TargetFinder,
    fn(&mut AiCx<'_, '_>, &mut Memories) -> Option<EntityRef>
);
fn_ref!(
    /// `StartAttacking.StartAttackingCondition`: whether the mob may look for a target.
    StartCondition,
    fn(&mut AiCx<'_, '_>, &mut Memories) -> bool
);
fn_ref!(
    /// `StopAttackingIfTargetInvalid.StopAttackCondition`: whether to stop attacking the
    /// (alive, same-level, attackable) target.
    StopCondition,
    fn(&mut AiCx<'_, '_>, &mut Memories, &LivingFacts) -> bool
);
fn_ref!(
    /// `StopAttackingIfTargetInvalid.TargetErasedCallback`: runs before the target is erased.
    TargetErased,
    fn(&mut AiCx<'_, '_>, &mut Memories, EntityRef)
);
fn_ref!(
    /// `MeleeAttack`'s `canAttackPredicate`.
    MeleeCondition,
    fn(&mut AiCx<'_, '_>) -> bool
);
fn_ref!(
    /// `SetWalkTargetFromAttackTargetIfTargetOutOfReach`'s speed function.
    SpeedOf,
    fn(&mut AiCx<'_, '_>) -> f32
);

/// Asks the `entity.target` hook about a brain target change.
fn target_event(
    cx: &mut AiCx<'_, '_>,
    target: Option<EntityRef>,
    reason: TargetReason,
) -> Decision<Option<EntityRef>> {
    let entity = cx.mob.id;
    let hooks = cx.mob.hooks();
    let scope = cx.mob.world.context_ref().hook_scope();
    hooks.ask(|hooks| {
        hooks.entity_target(
            scope,
            &EntityTarget {
                entity,
                target,
                reason,
            },
        )
    })
}

// =============================================================================================
// StartAttacking
// =============================================================================================

/// `StartAttacking.create([condition,] finder)` (a one-shot): with no attack target, the
/// finder's target becomes it when the mob can attack it (and Paper's event agrees); the
/// "can't reach walk target since" memory is erased.
#[derive(Debug, Clone, PartialEq)]
pub struct StartAttacking {
    /// `canAttackPredicate` (`None`: always).
    pub condition: Option<StartCondition>,
    /// `targetFinderFunction`.
    pub finder: TargetFinder,
}

const START_ATTACKING: &[Access] = &[
    Access::Absent(MemoryId::AttackTarget),
    Access::Registered(MemoryId::CantReachWalkTargetSince),
];

impl StartAttacking {
    /// `StartAttacking.create(finder)`.
    pub const fn new(finder: TargetFinder) -> Self {
        Self {
            condition: None,
            finder,
        }
    }

    /// The node of `StartAttacking.create(finder)`.
    pub const fn node(finder: TargetFinder) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::StartAttacking(Self::new(finder)))
    }

    /// The node of `StartAttacking.create(condition, finder)`.
    pub const fn node_if(condition: StartCondition, finder: TargetFinder) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::StartAttacking(Self {
            condition: Some(condition),
            finder,
        }))
    }

    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] =
        &[MemoryId::AttackTarget, MemoryId::CantReachWalkTargetSince];

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(START_ATTACKING) {
            return false;
        }
        if let Some(condition) = self.condition
            && !(condition.0)(cx, memories)
        {
            return false;
        }
        let Some(target) = (self.finder.0)(cx, memories) else {
            return false;
        };
        let Some(facts) = cx.mob.living(target) else {
            return false;
        };
        if !kinds::can_attack(cx.mob, &facts) {
            return false;
        }
        let reason = if facts.is_player {
            TargetReason::ClosestPlayer
        } else {
            TargetReason::ClosestEntity
        };
        let target = match target_event(cx, Some(target), reason) {
            Decision::Allow => target,
            Decision::Cancel => return false,
            Decision::Modify(None) => {
                memories.erase(MemoryId::AttackTarget);
                return true;
            }
            Decision::Modify(Some(other)) => {
                if cx.mob.living(other).is_none() {
                    return false;
                }
                other
            }
        };
        memories.set(MemoryId::AttackTarget, MemoryValue::Entity(target));
        memories.erase(MemoryId::CantReachWalkTargetSince);
        true
    }
}

// =============================================================================================
// StopAttackingIfTargetInvalid
// =============================================================================================

/// `StopAttackingIfTargetInvalid.create(stopWhen, onErased, canGrowTired)` (a one-shot): an
/// attack target the mob can no longer attack, that it is tired of trying to reach (no
/// progress for more than 200 ticks), that died, left the level, or that the stop condition
/// rejects is erased, after the callback. It always runs while there is a target (unless
/// Paper's event is cancelled).
#[derive(Debug, Clone, PartialEq)]
pub struct StopAttackingIfTargetInvalid {
    /// `stopAttackingWhen` (`None`: never).
    pub stop_when: Option<StopCondition>,
    /// `onTargetErased` (`None`: nothing).
    pub on_erased: Option<TargetErased>,
    /// `canGrowTiredOfTryingToReachTarget`.
    pub can_grow_tired: bool,
}

const STOP_ATTACKING: &[Access] = &[
    Access::Present(MemoryId::AttackTarget),
    Access::Registered(MemoryId::CantReachWalkTargetSince),
];

impl Default for StopAttackingIfTargetInvalid {
    fn default() -> Self {
        Self {
            stop_when: None,
            on_erased: None,
            can_grow_tired: true,
        }
    }
}

impl StopAttackingIfTargetInvalid {
    /// The node of `StopAttackingIfTargetInvalid.create()`.
    pub fn node() -> BehaviorNode {
        Self::node_with(Self::default())
    }

    /// The node of a configured behavior.
    pub const fn node_with(behavior: Self) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::StopAttackingIfTargetInvalid(behavior))
    }

    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] =
        &[MemoryId::AttackTarget, MemoryId::CantReachWalkTargetSince];

    /// `isTiredOfTryingToReachTarget`.
    fn tired(cx: &AiCx<'_, '_>, memories: &Memories) -> bool {
        memories
            .long(MemoryId::CantReachWalkTargetSince)
            .is_some_and(|since| cx.mob.game_time() - since > TIMEOUT_TO_GET_WITHIN_ATTACK_RANGE)
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(STOP_ATTACKING) {
            return false;
        }
        let Some(target) = memories.entity(MemoryId::AttackTarget) else {
            return false;
        };
        // A target the level no longer holds is either dead or in another level; Plank's
        // facts cannot tell which, so it reads as dead.
        let facts = cx.mob.living(target);
        let attackable = facts.as_ref().is_some_and(|f| kinds::can_attack(cx.mob, f));
        let tired = self.can_grow_tired && Self::tired(cx, memories);
        let alive = facts.as_ref().is_some_and(|f| f.alive);
        let stop = match (&facts, self.stop_when) {
            (Some(f), Some(stop_when)) if attackable && !tired && alive => {
                (stop_when.0)(cx, memories, f)
            }
            _ => false,
        };
        if attackable && !tired && alive && !stop {
            return true;
        }
        let reason = if !attackable && facts.is_some() {
            TargetReason::TargetInvalid
        } else if tired {
            TargetReason::ForgotTarget
        } else if !alive {
            TargetReason::TargetDied
        } else {
            TargetReason::TargetInvalid
        };
        match target_event(cx, None, reason) {
            Decision::Cancel => return false,
            Decision::Modify(Some(other)) => {
                memories.set(MemoryId::AttackTarget, MemoryValue::Entity(other));
                return true;
            }
            Decision::Allow | Decision::Modify(None) => {}
        }
        if let Some(on_erased) = self.on_erased {
            (on_erased.0)(cx, memories, target);
        }
        memories.erase(MemoryId::AttackTarget);
        true
    }
}

// =============================================================================================
// MeleeAttack
// =============================================================================================

/// `MeleeAttack.create([predicate,] cooldown)` (a one-shot): with an attack target and no
/// attack cooldown, a mob not holding a usable non-melee weapon whose target is within melee
/// range and visible looks at it, hits it (`doHurtTarget`) and cools down for `cooldown`
/// ticks.
#[derive(Debug, Clone, PartialEq)]
pub struct MeleeAttack {
    /// `canAttackPredicate` (`None`: always).
    pub condition: Option<MeleeCondition>,
    /// `cooldownBetweenAttacks` in ticks.
    pub cooldown: i32,
}

const MELEE_ATTACK: &[Access] = &[
    Access::Registered(MemoryId::LookTarget),
    Access::Present(MemoryId::AttackTarget),
    Access::Absent(MemoryId::AttackCoolingDown),
    Access::Present(MemoryId::NearestVisibleLivingEntities),
];

impl MeleeAttack {
    /// `MeleeAttack.create(cooldown)`.
    pub const fn new(cooldown: i32) -> Self {
        Self {
            condition: None,
            cooldown,
        }
    }

    /// The node of `MeleeAttack.create(cooldown)`.
    pub const fn node(cooldown: i32) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::MeleeAttack(Self::new(cooldown)))
    }

    /// The node of `MeleeAttack.create(predicate, cooldown)`.
    pub const fn node_if(condition: MeleeCondition, cooldown: i32) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::MeleeAttack(Self {
            condition: Some(condition),
            cooldown,
        }))
    }

    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[
        MemoryId::LookTarget,
        MemoryId::AttackTarget,
        MemoryId::AttackCoolingDown,
        MemoryId::NearestVisibleLivingEntities,
    ];

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(MELEE_ATTACK) {
            return false;
        }
        let Some(target) = memories.entity(MemoryId::AttackTarget) else {
            return false;
        };
        if let Some(condition) = self.condition
            && !(condition.0)(cx)
        {
            return false;
        }
        if holds_usable_non_melee_weapon(cx)
            || !within_melee_range(cx.mob, target)
            || !memories.contains_visible(cx, target)
        {
            return false;
        }
        memories.set(
            MemoryId::LookTarget,
            MemoryValue::Look(PositionTracker::Entity(target, true)),
        );
        // `MeleeAttack`: the swing comes before the hurt, as in the goal.
        crate::entity::mob::attack::swing_for_attack(cx.mob);
        // M11c1 HG: the hoglin's and the zoglin's own `doHurtTarget` read the brain;
        // M11c2 WD: the warden's own hit.
        let warden = matches!(
            cx.mob.mob().species,
            crate::entity::mob::species::Species::Warden(_)
        );
        if warden {
            crate::entity::mob::kinds::warden::brain_hurt_target(cx, memories, target);
        } else {
            kinds::hoglin::brain_hurt_target(cx, memories, target);
        }
        memories.set_with_expiry(
            MemoryId::AttackCoolingDown,
            MemoryValue::Bool(true),
            i64::from(self.cooldown),
        );
        true
    }
}

/// `isHolding(canUseNonMeleeWeapon)`: either hand holds a non-melee weapon the mob can use.
fn holds_usable_non_melee_weapon(cx: &AiCx<'_, '_>) -> bool {
    let mob = cx.mob.mob();
    [EquipmentSlot::Mainhand, EquipmentSlot::Offhand]
        .iter()
        .any(|slot| kinds::can_use_non_melee_weapon(mob, mob.mob.equipment.get(*slot)))
}

// =============================================================================================
// SetWalkTargetFromAttackTargetIfTargetOutOfReach
// =============================================================================================

/// The speed of [`SetWalkTargetFromAttackTargetIfTargetOutOfReach`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WalkSpeed {
    /// `create(speedModifier)`.
    Fixed(f32),
    /// `create(speedFunction)`.
    Of(SpeedOf),
}

/// `SetWalkTargetFromAttackTargetIfTargetOutOfReach.create(speed)` (a one-shot): with an
/// attack target, a visible target within attack range erases the walk target; otherwise the
/// mob looks at it and walks to it (close enough 0). It always runs while there is a target.
#[derive(Debug, Clone, PartialEq)]
pub struct SetWalkTargetFromAttackTargetIfTargetOutOfReach {
    /// The speed modifier.
    pub speed: WalkSpeed,
}

const OUT_OF_REACH: &[Access] = &[
    Access::Registered(MemoryId::WalkTarget),
    Access::Registered(MemoryId::LookTarget),
    Access::Present(MemoryId::AttackTarget),
    Access::Registered(MemoryId::NearestVisibleLivingEntities),
];

impl SetWalkTargetFromAttackTargetIfTargetOutOfReach {
    /// The node of `create(speedModifier)`.
    pub const fn node(speed: f32) -> BehaviorNode {
        BehaviorNode::OneShot(
            OneShotKind::SetWalkTargetFromAttackTargetIfTargetOutOfReach(Self {
                speed: WalkSpeed::Fixed(speed),
            }),
        )
    }

    /// The node of `create(speedFunction)`.
    pub const fn node_of(speed: SpeedOf) -> BehaviorNode {
        BehaviorNode::OneShot(
            OneShotKind::SetWalkTargetFromAttackTargetIfTargetOutOfReach(Self {
                speed: WalkSpeed::Of(speed),
            }),
        )
    }

    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
        MemoryId::AttackTarget,
        MemoryId::NearestVisibleLivingEntities,
    ];

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(OUT_OF_REACH) {
            return false;
        }
        let Some(target) = memories.entity(MemoryId::AttackTarget) else {
            return false;
        };
        let visible = memories.has(MemoryId::NearestVisibleLivingEntities)
            && memories.contains_visible(cx, target);
        if visible && within_attack_range(cx, target, PROJECTILE_ATTACK_RANGE_BUFFER) {
            memories.erase(MemoryId::WalkTarget);
        } else {
            let speed = match self.speed {
                WalkSpeed::Fixed(speed) => speed,
                WalkSpeed::Of(speed) => (speed.0)(cx),
            };
            memories.set(
                MemoryId::LookTarget,
                MemoryValue::Look(PositionTracker::Entity(target, true)),
            );
            memories.set(
                MemoryId::WalkTarget,
                MemoryValue::WalkTarget(WalkTarget {
                    target: PositionTracker::Entity(target, false),
                    speed,
                    close_enough: 0,
                }),
            );
        }
        true
    }
}

/// `ProjectileWeaponItem.getDefaultProjectileRange` of the item named `name`: a bow's 15, a
/// crossbow's 8; `None` for any other item.
pub fn default_projectile_range(name: &str) -> Option<i32> {
    match name {
        "minecraft:bow" => Some(15),
        "minecraft:crossbow" => Some(8),
        _ => None,
    }
}

/// `BehaviorUtils.isWithinAttackRange(body, target, margin)`: a mob holding a projectile
/// weapon it can use is in range closer than the weapon's range minus `margin`; any other is
/// in melee range.
pub fn within_attack_range(cx: &AiCx<'_, '_>, target: EntityRef, margin: i32) -> bool {
    let mob = cx.mob.mob();
    let main = mob.mob.equipment.get(EquipmentSlot::Mainhand);
    if let Some(range) = default_projectile_range(main.item().name())
        && kinds::can_use_non_melee_weapon(mob, main)
    {
        let Some(facts) = cx.mob.living(target) else {
            return false;
        };
        let reach = f64::from(range - margin);
        return distance_sqr(cx.mob.base().pos, facts.pos) < reach * reach;
    }
    within_melee_range(cx.mob, target)
}
