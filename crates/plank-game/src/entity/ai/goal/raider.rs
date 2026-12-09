//! The witch's target goals (M11b WPS): `NearestHealableRaiderTargetGoal` and
//! `NearestAttackableWitchTargetGoal`. Their state lives in the witch's record
//! ([`crate::entity::mob::species::WitchData`]), because the witch's `aiStep` sets it while the
//! AI is detached.
//!
//! Raids are not simulated, so the healing goal never finds a target; it still draws what
//! vanilla draws: with its cooldown at or below 0 (always, without a raid, as `aiStep` counts
//! it down from 0), every `canUse` draws `E.nextBoolean()` before the raid check fails.

use super::combat::set_aggressive;
use super::target::{EntityClass, NearestAttackableTargetGoal, TargetBase, dist_sqr, inflate};
use super::{Flags, LOOK, MOVE, TARGET};
use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::mob::MobCtx;
use crate::entity::mob::species::{Species, WitchData};
use crate::hooks::TargetReason;

/// The witch fields of the mob in `cx`, `None` for another mob.
fn witch(cx: &AiCx<'_, '_>) -> Option<WitchData> {
    match &cx.mob.mob().species {
        Species::Witch(data) => Some(*data),
        _ => None,
    }
}

/// `NearestHealableRaiderTargetGoal(witch, Raider.class, true, ...)`: see the module
/// documentation.
#[derive(Debug, Clone, PartialEq)]
pub struct NearestHealableRaiderTargetGoal {
    /// The shared target rules (never started without a raid).
    pub base: TargetBase,
}

impl Default for NearestHealableRaiderTargetGoal {
    fn default() -> Self {
        Self {
            base: TargetBase::new(true, false),
        }
    }
}

impl NearestHealableRaiderTargetGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        TARGET
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "NearestHealableRaiderTargetGoal"
    }

    /// `canUse`: a cooldown above 0 fails without a draw; otherwise `E.nextBoolean()`, then the
    /// raid check, which fails (raids are not simulated).
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let cooldown = witch(cx).map_or(1, |witch| witch.heal_cooldown);
        if cooldown > 0 {
            return false;
        }
        let _ = cx.mob.e().next_boolean();
        false
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.base.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start` (unreachable without a raid).
    pub fn start(&mut self, _cx: &mut AiCx<'_, '_>) {
        self.base.start();
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.base.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `NearestAttackableWitchTargetGoal(witch, Player.class, 10, true, false, null)`: the nearest
/// attackable target goal, used only while the witch's `canAttack` holds (no draw otherwise).
#[derive(Debug, Clone, PartialEq)]
pub struct NearestAttackableWitchTargetGoal {
    /// The nearest attackable target goal it extends.
    pub inner: NearestAttackableTargetGoal,
}

impl NearestAttackableWitchTargetGoal {
    /// The witch's player goal.
    pub fn new(inner: NearestAttackableTargetGoal) -> Self {
        Self { inner }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        TARGET
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "NearestAttackableWitchTargetGoal"
    }

    /// `canUse`: `canAttack`, then the nearest attackable target goal's.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if !witch(cx).is_none_or(|witch| witch.can_attack) {
            return false;
        }
        self.inner.can_use(cx)
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.inner.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.stop(cx);
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.tick(cx);
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `Raider`'s and `AbstractIllager`'s goals (M11c1 IP).
///
/// Raids are not simulated (M11e), so every goal that needs one never starts and draws
/// nothing: `ObtainRaidLeaderBannerGoal` (a raider that cannot pick up a banner: no active
/// raid), `PathfindToRaidGoal`, `RaiderMoveThroughVillageGoal`, `RaiderCelebration` and
/// `RaiderOpenDoorGoal`.
///
/// **`HoldGroundAttackGoal`** (pillager and vindicator, hostile radius 10): outside a raid, a
/// patrolling raider with a target that is not aggressive, and not last hurt by a player,
/// stops its navigation and hands its target to every living raider within 8 blocks (box
/// grown by 8, no sight test). Every tick it looks at a target farther than the radius (and
/// `E.nextInt(50) == 0` plays its ambient sound) or turns aggressive within it. On `stop`
/// with a target, the nearby raiders take that target and turn aggressive, and so does the
/// mob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RaiderGoal {
    /// `HoldGroundAttackGoal` (hostile radius 10).
    HoldGroundAttack,
    /// `ObtainRaidLeaderBannerGoal`.
    ObtainRaidLeaderBanner,
    /// `RaiderMoveThroughVillageGoal`.
    RaiderMoveThroughVillage,
    /// `RaiderCelebration`.
    RaiderCelebration,
    /// `RaiderOpenDoorGoal`.
    RaiderOpenDoor,
    /// `PathfindToRaidGoal`.
    PathfindToRaid,
}

/// `HoldGroundAttackGoal.hostileRadiusSqr` of the pillager and the vindicator (10²).
const HOSTILE_RADIUS_SQR: f64 = 100.0;
/// The shout range of `HoldGroundAttackGoal`.
const SHOUT_RANGE: f64 = 8.0;

/// `PatrollingMonster.registerGoals` then `Raider.registerGoals`: the long-distance patrol 4,
/// obtain the leader banner 1, pathfind to the raid 3, move through the village (1.05) 4,
/// celebrate 5. Every raider (the illagers, the ravager, the witch) registers them first.
pub fn register_raider_goals(ai: &mut crate::entity::ai::MobAi) {
    use super::GoalKind;
    let goals = &mut ai.goals;
    goals.add(4, GoalKind::Patrol(super::patrol::PatrolGoal::default()));
    goals.add(1, GoalKind::Raider(RaiderGoal::ObtainRaidLeaderBanner));
    goals.add(3, GoalKind::Raider(RaiderGoal::PathfindToRaid));
    goals.add(4, GoalKind::Raider(RaiderGoal::RaiderMoveThroughVillage));
    goals.add(5, GoalKind::Raider(RaiderGoal::RaiderCelebration));
}

impl RaiderGoal {
    /// Every goal of the enum, in declaration order.
    pub const ALL: &'static [Self] = &[
        Self::HoldGroundAttack,
        Self::ObtainRaidLeaderBanner,
        Self::RaiderMoveThroughVillage,
        Self::RaiderCelebration,
        Self::RaiderOpenDoor,
        Self::PathfindToRaid,
    ];

    /// The goal's flags.
    #[allow(clippy::match_same_arms, reason = "one arm per vanilla goal")]
    pub fn flags(&self) -> Flags {
        match self {
            Self::HoldGroundAttack => MOVE | LOOK,
            Self::ObtainRaidLeaderBanner => MOVE,
            Self::RaiderMoveThroughVillage => MOVE,
            Self::RaiderCelebration => MOVE,
            Self::RaiderOpenDoor => 0,
            Self::PathfindToRaid => MOVE,
        }
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::HoldGroundAttack => "HoldGroundAttackGoal",
            Self::ObtainRaidLeaderBanner => "ObtainRaidLeaderBannerGoal",
            Self::RaiderMoveThroughVillage => "RaiderMoveThroughVillageGoal",
            Self::RaiderCelebration => "RaiderCelebration",
            Self::RaiderOpenDoor => "RaiderOpenDoorGoal",
            Self::PathfindToRaid => "PathfindToRaidGoal",
        }
    }

    /// `canUse`: only the hold-ground goal can start without a raid.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::HoldGroundAttack => hold_ground_can_use(cx),
            _ => false,
        }
    }

    /// `canContinueToUse` (`canUse`).
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_use(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        let _ = self;
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        if *self == Self::HoldGroundAttack {
            cx.nav.stop();
            let target = cx.mob.target();
            for other in nearby_raiders(cx) {
                other_mob(cx, other, |mob| {
                    mob.set_target(target, TargetReason::Unknown);
                });
            }
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        if *self != Self::HoldGroundAttack {
            return;
        }
        let Some(target) = cx.mob.target() else {
            return;
        };
        for other in nearby_raiders(cx) {
            other_mob(cx, other, |mob| {
                mob.set_target(Some(target), TargetReason::Unknown);
                if mob.entity().is_some() {
                    set_aggressive(mob, true);
                }
            });
        }
        set_aggressive(cx.mob, true);
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        if *self != Self::HoldGroundAttack {
            return;
        }
        let Some(target) = cx.mob.target() else {
            return;
        };
        let Some(facts) = cx.mob.living(target) else {
            return;
        };
        if dist_sqr(cx.mob.base().pos, facts.pos) > HOSTILE_RADIUS_SQR {
            cx.look.set_look_at_entity(cx.mob, target, 30.0, 30.0);
            if cx.mob.e().next_int(50) == 0 {
                let id = cx.mob.id;
                crate::entity::mob::spawn::play_ambient_sound(cx.mob.world, id);
            }
        } else {
            set_aggressive(cx.mob, true);
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        *self == Self::HoldGroundAttack
    }
}

/// `HoldGroundAttackGoal.canUse`: no raid, patrolling, a target, not aggressive, and not last
/// hurt by a player.
fn hold_ground_can_use(cx: &mut AiCx<'_, '_>) -> bool {
    let record = cx.mob.mob();
    let patrolling = record
        .species
        .raider()
        .is_some_and(|raider| raider.patrolling);
    let aggressive = record.mob.aggressive;
    let hurt_by_player = matches!(record.mob.last_hurt_by_mob, Some((EntityRef::Player(_), _)));
    patrolling && !aggressive && !hurt_by_player && cx.mob.target().is_some()
}

/// The living raiders within 8 blocks of the mob (its box grown by 8), itself excluded:
/// `getNearbyEntities(Raider.class, forNonCombat().range(8).ignoreLineOfSight()
/// .ignoreInvisibilityTesting(), mob, box)`.
fn nearby_raiders(cx: &AiCx<'_, '_>) -> Vec<i32> {
    let me = EntityRef::Stored(cx.mob.id);
    let pos = cx.mob.base().pos;
    let area = inflate(
        cx.mob.base().bounding_box(),
        SHOUT_RANGE,
        SHOUT_RANGE,
        SHOUT_RANGE,
    );
    cx.mob
        .living_in_of(
            &area,
            &|type_id, is_player| !is_player && EntityClass::Raider.matches(type_id),
            &mut |facts| {
                facts.entity != me
                    && facts.alive
                    && !facts.spectator
                    && dist_sqr(pos, facts.pos) <= SHOUT_RANGE * SHOUT_RANGE
            },
        )
        .into_iter()
        .filter_map(|facts| match facts.entity {
            EntityRef::Stored(id) => Some(id),
            EntityRef::Player(_) => None,
        })
        .collect()
}

/// Runs `f` on the stored mob `id` as its own context.
fn other_mob(cx: &mut AiCx<'_, '_>, id: i32, f: impl FnOnce(&mut MobCtx<'_>)) {
    let mut other = MobCtx {
        world: &mut *cx.mob.world,
        players: &mut *cx.mob.players,
        id,
    };
    if other.entity().is_some() {
        f(&mut other);
    }
}
