//! The witch's target goals (M11b WPS): `NearestHealableRaiderTargetGoal` and
//! `NearestAttackableWitchTargetGoal`. Their state lives in the witch's record
//! ([`crate::entity::mob::species::WitchData`]), because the witch's `aiStep` sets it while the
//! AI is detached.
//!
//! The healing goal finds the nearest raider of an active raid (never a witch) once its
//! cooldown is over. It draws what vanilla draws before the raid check: with its cooldown at or
//! below 0, every `canUse` draws `E.nextBoolean()`.

use super::combat::set_aggressive;
use super::door::OpenDoorGoal;
use super::target::{EntityClass, NearestAttackableTargetGoal, TargetSelector, dist_sqr, inflate};
use super::{Flags, LOOK, MOVE, TARGET, reduced_tick_delay};
use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::ai::path::path::Path;
use crate::entity::data::{DataValue, index};
use crate::entity::mob::MobCtx;
use crate::entity::mob::species::{Species, WitchData};
use crate::hooks::{Decision, EntityPickupItem, ItemRef, TargetReason};
use crate::village::raid_live::raider_joins;
use crate::village::raid_raider::{
    CurrentRaid, cannot_pick_up_banner, celebrate_sound, celebration_can_use, current_raid,
    has_active_raid, is_village, move_through_village_raid_ok, pathfind_to_raid_can_continue,
    pathfind_to_raid_can_use, wave_leader,
};
use plank_data::shapes::Aabb;
use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_types::BlockPos;

/// `PathfindToRaidGoal`'s state: when it may recruit nearby raiders again.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PathfindToRaid {
    recruitment_tick: i32,
}

impl PathfindToRaid {
    /// A fresh goal.
    pub const fn new() -> Self {
        Self {
            recruitment_tick: 0,
        }
    }
}

/// `RaiderMoveThroughVillageGoal`'s state: the home it walks to, the homes it already visited
/// (at most three are kept) and whether it got stuck.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MoveThroughVillage {
    poi_pos: Option<BlockPos>,
    visited: Vec<BlockPos>,
    stuck: bool,
}

impl MoveThroughVillage {
    /// A fresh goal.
    pub const fn new() -> Self {
        Self {
            poi_pos: None,
            visited: Vec::new(),
            stuck: false,
        }
    }
}

/// `RaiderCelebration`'s state: whether it is celebrating (the synched `IS_CELEBRATING`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RaiderCelebration {
    celebrating: bool,
}

impl RaiderCelebration {
    /// A fresh goal.
    pub const fn new() -> Self {
        Self { celebrating: false }
    }

    /// Whether the goal is celebrating.
    pub const fn is_celebrating(&self) -> bool {
        self.celebrating
    }
}

/// `ObtainRaidLeaderBannerGoal`'s state: the banners found unreachable (item entity, the game
/// time to retry after) and the path to the banner it pursues.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ObtainBanner {
    unreachable_banners: Vec<(i32, i64)>,
    path_to_banner: Option<Path>,
    pursued_banner: Option<i32>,
}

impl ObtainBanner {
    /// A fresh goal.
    pub const fn new() -> Self {
        Self {
            unreachable_banners: Vec::new(),
            path_to_banner: None,
            pursued_banner: None,
        }
    }

    /// The banner it is walking to, if any.
    pub const fn pursued_banner(&self) -> Option<i32> {
        self.pursued_banner
    }
}

/// The witch fields of the mob in `cx`, `None` for another mob.
fn witch(cx: &AiCx<'_, '_>) -> Option<WitchData> {
    match &cx.mob.mob().species {
        Species::Witch(data) => Some(*data),
        _ => None,
    }
}

/// `NearestHealableRaiderTargetGoal(witch, Raider.class, true, ...)`: the nearest attackable
/// target goal over raiders with the raid selector, plus the source's own cooldown gate and
/// boolean draw.
#[derive(Debug, Clone, PartialEq)]
pub struct NearestHealableRaiderTargetGoal {
    /// The nearest attackable target goal it extends (interval 500, must see, no reach).
    pub inner: NearestAttackableTargetGoal,
}

impl Default for NearestHealableRaiderTargetGoal {
    fn default() -> Self {
        Self {
            inner: NearestAttackableTargetGoal::new(
                EntityClass::Raider,
                500,
                true,
                false,
                TargetSelector::HealableRaider,
            ),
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

    /// `canUse`: a cooldown above 0 fails without a draw; otherwise `E.nextBoolean()` first
    /// (drawn even without a raid), then the active raid check, then the target search.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let cooldown = witch(cx).map_or(1, |witch| witch.heal_cooldown);
        if cooldown > 0 {
            return false;
        }
        if !cx.mob.e().next_boolean() {
            return false;
        }
        if !has_active_raid(cx.mob.world.as_dyn(), cx.mob.base().uuid) {
            return false;
        }
        self.inner.find_target(cx, 1.0);
        self.inner.target.is_some()
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.inner.can_continue(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the cooldown resets to `reducedTickDelay(200)` (`aiStep` turns it into the
    /// witch's `canAttack`), then the target is set.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        if let Species::Witch(data) = &mut cx.mob.mob_mut().species {
            data.heal_cooldown = reduced_tick_delay(200);
        }
        self.inner.start(cx);
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.inner.stop(cx);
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

/// `Raider`'s and `AbstractIllager`'s goals (M11c1 IP, M11e RV).
///
/// `HoldGroundAttackGoal` (pillager and vindicator, hostile radius 10): outside a raid, a
/// patrolling raider with a target that is not aggressive, and not last hurt by a player,
/// stops its navigation and hands its target to every living raider within 8 blocks (box
/// grown by 8, no sight test). Every tick it looks at a target farther than the radius (and
/// `E.nextInt(50) == 0` plays its ambient sound) or turns aggressive within it. On `stop`
/// with a target, the nearby raiders take that target and turn aggressive, and so does the
/// mob.
///
/// The raid goals (RV) read their raid through `BlockWorld::raid_level` and the level's
/// transient [`RaidRuntimes`](crate::village::raid::RaidRuntimes) in the world context:
/// `PathfindToRaidGoal` walks to the raid centre and recruits nearby raiders,
/// `RaiderMoveThroughVillageGoal` visits village homes, and `RaiderCelebration` celebrates
/// a lost village raid. `ObtainRaidLeaderBannerGoal` follows a dropped ominous banner and the
/// raider that takes it leads its wave (the head banner, `setLeader` and `setPatrolLeader`).
///
/// Every raid goal keeps its own state in the variant, so the selector's goal instance
/// persists it across ticks.
#[derive(Debug, Clone, PartialEq)]
pub enum RaiderGoal {
    /// `HoldGroundAttackGoal` (hostile radius 10).
    HoldGroundAttack,
    /// `ObtainRaidLeaderBannerGoal`.
    ObtainRaidLeaderBanner(ObtainBanner),
    /// `RaiderMoveThroughVillageGoal` (speed 1.05, distance 1 to the POI).
    RaiderMoveThroughVillage(MoveThroughVillage),
    /// `RaiderCelebration`.
    RaiderCelebration(RaiderCelebration),
    /// `RaiderOpenDoorGoal` (`OpenDoorGoal` with `closeDoor = false`).
    RaiderOpenDoor(OpenDoorGoal),
    /// `PathfindToRaidGoal`.
    PathfindToRaid(PathfindToRaid),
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
    goals.add(
        1,
        GoalKind::Raider(RaiderGoal::ObtainRaidLeaderBanner(ObtainBanner::new())),
    );
    goals.add(
        3,
        GoalKind::Raider(RaiderGoal::PathfindToRaid(PathfindToRaid::new())),
    );
    goals.add(
        4,
        GoalKind::Raider(RaiderGoal::RaiderMoveThroughVillage(
            MoveThroughVillage::new(),
        )),
    );
    goals.add(
        5,
        GoalKind::Raider(RaiderGoal::RaiderCelebration(RaiderCelebration::new())),
    );
}

impl RaiderGoal {
    /// Every goal of the enum, in declaration order.
    pub const ALL: &'static [Self] = &[
        Self::HoldGroundAttack,
        Self::ObtainRaidLeaderBanner(ObtainBanner::new()),
        Self::RaiderMoveThroughVillage(MoveThroughVillage::new()),
        Self::RaiderCelebration(RaiderCelebration::new()),
        Self::RaiderOpenDoor(OpenDoorGoal::new(false)),
        Self::PathfindToRaid(PathfindToRaid::new()),
    ];

    /// The goal's flags.
    #[allow(clippy::match_same_arms, reason = "one arm per vanilla goal")]
    pub fn flags(&self) -> Flags {
        match self {
            Self::HoldGroundAttack => MOVE | LOOK,
            Self::ObtainRaidLeaderBanner(_) => MOVE,
            Self::RaiderMoveThroughVillage(_) => MOVE,
            Self::RaiderCelebration(_) => MOVE,
            Self::RaiderOpenDoor(_) => 0,
            Self::PathfindToRaid(_) => MOVE,
        }
    }

    /// The Java class name.
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::HoldGroundAttack => "HoldGroundAttackGoal",
            Self::ObtainRaidLeaderBanner(_) => "ObtainRaidLeaderBannerGoal",
            Self::RaiderMoveThroughVillage(_) => "RaiderMoveThroughVillageGoal",
            Self::RaiderCelebration(_) => "RaiderCelebration",
            Self::RaiderOpenDoor(_) => "RaiderOpenDoorGoal",
            Self::PathfindToRaid(_) => "PathfindToRaidGoal",
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::HoldGroundAttack => hold_ground_can_use(cx),
            Self::ObtainRaidLeaderBanner(goal) => obtain_banner_can_use(cx, goal),
            Self::RaiderMoveThroughVillage(goal) => move_through_can_use(cx, goal),
            Self::RaiderCelebration(_) => celebration_can_use_goal(cx),
            // `RaiderOpenDoorGoal.canUse`: the door search, then the active-raid gate.
            Self::RaiderOpenDoor(goal) => {
                goal.can_use(cx) && has_active_raid(cx.mob.world.as_dyn(), cx.mob.base().uuid)
            }
            Self::PathfindToRaid(_) => pathfind_can_use(cx),
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::HoldGroundAttack => hold_ground_can_use(cx),
            Self::RaiderCelebration(_) => celebration_can_use_goal(cx),
            Self::PathfindToRaid(_) => pathfind_can_continue_goal(cx),
            Self::RaiderMoveThroughVillage(goal) => move_through_can_continue(cx, goal),
            Self::ObtainRaidLeaderBanner(goal) => obtain_banner_can_continue(cx, goal),
            Self::RaiderOpenDoor(goal) => goal.can_continue(),
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        let _ = self;
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::HoldGroundAttack => {
                cx.nav.stop();
                let target = cx.mob.target();
                for other in nearby_raiders(cx) {
                    other_mob(cx, other, |mob| {
                        mob.set_target(target, TargetReason::Unknown);
                    });
                }
            }
            Self::RaiderCelebration(goal) => {
                goal.celebrating = true;
                set_celebrating_flag(cx.mob, true);
            }
            Self::RaiderMoveThroughVillage(goal) => move_through_start(cx, goal),
            Self::ObtainRaidLeaderBanner(goal) => obtain_banner_start(cx, goal),
            Self::RaiderOpenDoor(goal) => goal.start(cx),
            Self::PathfindToRaid(_) => {}
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::HoldGroundAttack => {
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
            Self::RaiderCelebration(goal) => {
                goal.celebrating = false;
                set_celebrating_flag(cx.mob, false);
            }
            Self::RaiderMoveThroughVillage(goal) => move_through_stop(cx, goal),
            Self::ObtainRaidLeaderBanner(goal) => obtain_banner_stop(goal),
            Self::RaiderOpenDoor(goal) => goal.stop(cx),
            Self::PathfindToRaid(_) => {}
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::HoldGroundAttack => hold_ground_tick(cx),
            Self::RaiderCelebration(_) => celebration_tick(cx),
            Self::RaiderMoveThroughVillage(goal) => move_through_tick(cx, goal),
            Self::PathfindToRaid(goal) => pathfind_tick(cx, goal),
            Self::ObtainRaidLeaderBanner(goal) => obtain_banner_tick(cx, goal),
            Self::RaiderOpenDoor(goal) => goal.tick(cx),
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        // `DoorInteractGoal.requiresUpdateEveryTick` is true.
        matches!(self, Self::HoldGroundAttack | Self::RaiderOpenDoor(_))
    }
}

/// `HoldGroundAttackGoal.canUse`: no raid, patrolling, a target, not aggressive, and not last
/// hurt by a player.
fn hold_ground_can_use(cx: &mut AiCx<'_, '_>) -> bool {
    let record = cx.mob.mob();
    let patrolling = record
        .species
        .raider()
        .is_some_and(|raider| raider.raid.is_none() && raider.patrolling);
    let aggressive = record.mob.aggressive;
    let hurt_by_player = matches!(record.mob.last_hurt_by_mob, Some((EntityRef::Player(_), _)));
    patrolling && !aggressive && !hurt_by_player && cx.mob.target().is_some()
}

/// `HoldGroundAttackGoal.tick`.
fn hold_ground_tick(cx: &mut AiCx<'_, '_>) {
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

// ---------------------------------------------------------------------------------------------
// The raid goals (RV)
// ---------------------------------------------------------------------------------------------

/// `RaiderMoveThroughVillageGoal`'s speed modifier (1.05F).
const MOVE_THROUGH_SPEED: f64 = 1.05;

/// `(float) (Math.PI / 10)`, widened for the random-position search.
fn move_through_angle() -> f64 {
    f64::from(std::f32::consts::PI / 10.0)
}

/// The mob's own UUID.
fn uuid(cx: &AiCx<'_, '_>) -> u128 {
    cx.mob.base().uuid
}

/// The raid the mob belongs to, if any (`getCurrentRaid`).
fn current(cx: &mut AiCx<'_, '_>) -> Option<CurrentRaid> {
    let uuid = uuid(cx);
    current_raid(cx.mob.world, uuid)
}

/// `ServerLevel.isVillage(mob.blockPosition())`.
fn in_village(cx: &mut AiCx<'_, '_>) -> bool {
    let pos = cx.mob.base().block_pos();
    is_village(cx.mob.world, pos)
}

/// `PathfindToRaidGoal.canUse`.
fn pathfind_can_use(cx: &mut AiCx<'_, '_>) -> bool {
    let has_target = cx.mob.target().is_some();
    let controlling =
        crate::entity::mount::controlling_passenger(cx.mob.world.as_dyn(), cx.mob.id).is_some();
    let current = current(cx);
    let in_village = in_village(cx);
    pathfind_to_raid_can_use(has_target, controlling, current.as_ref(), in_village)
}

/// `PathfindToRaidGoal.canContinueToUse`.
fn pathfind_can_continue_goal(cx: &mut AiCx<'_, '_>) -> bool {
    let current = current(cx);
    let in_village = in_village(cx);
    pathfind_to_raid_can_continue(current.as_ref(), in_village)
}

/// `PathfindToRaidGoal.tick`: recruit every 20 ticks, then walk towards the raid centre when
/// the mob is not already pathfinding.
fn pathfind_tick(cx: &mut AiCx<'_, '_>, goal: &mut PathfindToRaid) {
    let Some(current) = current(cx) else {
        return;
    };
    if !current.raid.active {
        return;
    }
    let tick_count = cx.mob.base().tick_count;
    if tick_count > goal.recruitment_tick {
        goal.recruitment_tick = tick_count + 20;
        recruit_nearby(cx, &current);
    }
    if !cx.nav.is_done() {
        return;
    }
    let towards = current.raid.bottom_center();
    if let Some(pos) = crate::entity::ai::random_pos::default_pos_towards(
        cx.mob,
        &*cx.nav,
        15,
        4,
        towards,
        std::f64::consts::FRAC_PI_2,
    ) {
        cx.nav.move_to_pos(cx.mob, pos.x, pos.y, pos.z, 1.0);
    }
}

/// `PathfindToRaidGoal.recruitNearby`: the raiders within 16 blocks that have no active raid
/// and may join one join `current`.
fn recruit_nearby(cx: &mut AiCx<'_, '_>, current: &CurrentRaid) {
    if !current.raid.active {
        return;
    }
    let me = cx.mob.id;
    let area = inflate(cx.mob.base().bounding_box(), 16.0, 16.0, 16.0);
    let candidates: Vec<i32> = cx
        .mob
        .living_in_of(
            &area,
            &|type_id, is_player| !is_player && EntityClass::Raider.matches(type_id),
            &mut |facts| facts.alive && !facts.spectator && facts.entity != EntityRef::Stored(me),
        )
        .into_iter()
        .filter_map(|facts| match facts.entity {
            EntityRef::Stored(id) => Some(id),
            EntityRef::Player(_) => None,
        })
        .collect();
    let raid = current.raid.id;
    let wave = current.raid.groups_spawned;
    for id in candidates {
        let Some(uuid) = raider_uuid(cx.mob.world, id) else {
            continue;
        };
        if current_raid(cx.mob.world, uuid).is_some_and(|joined| joined.raid.active) {
            continue;
        }
        if !raider_can_join(cx.mob.world, id) {
            continue;
        }
        let _ = raider_joins(cx.mob.world, raid, wave, id);
    }
}

/// The UUID of the stored mob `id`.
fn raider_uuid(world: &mut dyn crate::world::BlockWorld, id: i32) -> Option<u128> {
    Some(world.context().entities.get(id)?.base.uuid)
}

/// The stored mob `id`.
fn stored_mob(
    world: &mut dyn crate::world::BlockWorld,
    id: i32,
) -> Option<&mut crate::entity::mob::Mob> {
    match &mut world.context().entities.get_mut(id)?.kind {
        crate::entity::EntityKind::Mob(mob) => Some(mob),
        _ => None,
    }
}

/// The raider fields of the stored mob `id`.
fn raider_data(
    world: &mut dyn crate::world::BlockWorld,
    id: i32,
) -> Option<&mut crate::entity::mob::species::RaiderData> {
    stored_mob(world, id)?.species.raider_mut()
}

/// `Raids.canJoinRaid` of the stored mob `id`: alive, `canJoinRaid`, not stuck.
fn raider_can_join(world: &mut dyn crate::world::BlockWorld, id: i32) -> bool {
    let Some(mob) = stored_mob(world, id) else {
        return false;
    };
    let alive = !mob.living.dead;
    let no_action_time = mob.mob.body.no_action_time;
    let can_join = mob
        .species
        .raider()
        .is_some_and(|raider| raider.can_join_raid);
    crate::village::raid_raider::can_join_raid(alive, can_join, no_action_time)
}

/// The raider kind of a species, `None` for a non-raider.
fn raider_kind_of(species: &Species) -> Option<crate::village::raid_waves::RaiderKind> {
    use crate::village::raid_waves::RaiderKind;
    match species {
        Species::Pillager(_) => Some(RaiderKind::Pillager),
        Species::Vindicator(_) => Some(RaiderKind::Vindicator),
        Species::Evoker(_) => Some(RaiderKind::Evoker),
        Species::Ravager(_) => Some(RaiderKind::Ravager),
        Species::Witch(_) => Some(RaiderKind::Witch),
        _ => None,
    }
}

/// `ObtainRaidLeaderBannerGoal.canUse`'s gate: the mob-griefing rule, an active raid, a kind
/// that can lead, no banner on the head and no leader of the wave.
fn cannot_pick_up_banner_goal(cx: &mut AiCx<'_, '_>) -> bool {
    let mob_griefing = cx.mob.world.context_ref().rules.mob_griefing;
    let Some(current) = current(cx) else {
        return true;
    };
    let can_be_leader = raider_kind_of(&cx.mob.mob().species)
        .is_some_and(crate::village::raid_waves::RaiderKind::can_be_leader);
    let has_banner = {
        let head = cx.mob.mob().mob.equipment.get(EquipmentSlot::Head);
        is_ominous_banner(head)
    };
    let leader_present = wave_leader(cx.mob.world, current.raid.id, current.wave).is_some();
    cannot_pick_up_banner(
        mob_griefing,
        Some(&current),
        can_be_leader,
        has_banner,
        leader_present,
    )
}

/// Whether `stack` is the ominous banner, by its full item details (`ItemStack.matches` with
/// `Raid.getOminousBannerInstance`): the white banner with its eight pattern layers, its name,
/// rarity and hidden tooltip.
fn is_ominous_banner(stack: &ItemStack) -> bool {
    static BANNER: std::sync::OnceLock<ItemStack> = std::sync::OnceLock::new();
    if stack.is_empty() {
        return false;
    }
    let banner = BANNER.get_or_init(crate::entity::mob::kinds::illager::ominous_banner);
    stack.is_same_item_same_components(banner)
}

/// The item entities in `area` a raider may want: alive, not empty, no pickup delay, an
/// ominous banner (`Raider.ALLOWED_ITEMS`).
fn banner_items(cx: &AiCx<'_, '_>, area: Aabb) -> Vec<i32> {
    let entities = &cx.mob.world.context_ref().entities;
    entities
        .query(&area, |_| true)
        .into_iter()
        .filter_map(|entry| match entry {
            crate::entity::index::IndexEntry::Entity(id) => Some(id),
            crate::entity::index::IndexEntry::Player(_) => None,
        })
        .filter(|id| {
            entities.get(*id).is_some_and(|entity| {
                entity.base.is_alive()
                    && matches!(
                        &entity.kind,
                        crate::entity::EntityKind::Item(item)
                            if item.pickup_delay == 0
                                && !item.stack().is_empty()
                                && is_ominous_banner(item.stack())
                    )
            })
        })
        .collect()
}

/// The stack of the item entity `id`.
fn item_stack(cx: &AiCx<'_, '_>, id: i32) -> Option<ItemStack> {
    match &cx.mob.world.context_ref().entities.get(id)?.kind {
        crate::entity::EntityKind::Item(item) => Some(item.stack().clone()),
        _ => None,
    }
}

/// `ObtainRaidLeaderBannerGoal.canUse`: the gate, then the banners in the follow-range box
/// (the box grown by the follow range horizontally and 8 vertically). A banner whose path is
/// reachable is pursued; the others are cached as unreachable for 600 ticks. The cached list is
/// rebuilt on every search, as the source's temporary map.
fn obtain_banner_can_use(cx: &mut AiCx<'_, '_>, goal: &mut ObtainBanner) -> bool {
    if cannot_pick_up_banner_goal(cx) {
        return false;
    }
    let follow_range = crate::entity::ai::navigation::base_follow_range(cx.mob.type_id());
    let area = inflate(
        cx.mob.base().bounding_box(),
        follow_range,
        8.0,
        follow_range,
    );
    let candidates = banner_items(cx, area);
    let game_time = cx.mob.world.game_time();
    let mut unreachable = Vec::new();
    for id in candidates {
        if let Some((_, until)) = goal
            .unreachable_banners
            .iter()
            .find(|(cached, _)| *cached == id)
            && game_time < *until
        {
            unreachable.push((id, *until));
            continue;
        }
        let path = cx
            .nav
            .create_path_to_entity(cx.mob, EntityRef::Stored(id), 1)
            .filter(|path| path.reached);
        if let Some(path) = path {
            goal.path_to_banner = Some(path);
            goal.pursued_banner = Some(id);
            return true;
        }
        unreachable.push((id, game_time + 600));
    }
    goal.unreachable_banners = unreachable;
    false
}

/// `ObtainRaidLeaderBannerGoal.canContinueToUse`: the pursued banner still exists, the path
/// is not done, and the gate still allows it.
fn obtain_banner_can_continue(cx: &mut AiCx<'_, '_>, goal: &ObtainBanner) -> bool {
    let (Some(pursued), Some(path)) = (goal.pursued_banner, goal.path_to_banner.as_ref()) else {
        return false;
    };
    let gone = cx
        .mob
        .world
        .context_ref()
        .entities
        .get(pursued)
        .is_none_or(|entity| !entity.base.is_alive());
    if gone || path.is_done() {
        return false;
    }
    !cannot_pick_up_banner_goal(cx)
}

/// `ObtainRaidLeaderBannerGoal.start`: follow the path at 1.15.
fn obtain_banner_start(cx: &mut AiCx<'_, '_>, goal: &ObtainBanner) {
    let path = goal.path_to_banner.clone();
    cx.nav.move_to_path(cx.mob, path, 1.15);
}

/// `ObtainRaidLeaderBannerGoal.stop`.
fn obtain_banner_stop(goal: &mut ObtainBanner) {
    goal.path_to_banner = None;
    goal.pursued_banner = None;
}

/// Whether the item entity `id` is within `distance` of the mob.
fn closer_than(cx: &AiCx<'_, '_>, id: i32, distance: f64) -> bool {
    let Some(entity) = cx.mob.world.context_ref().entities.get(id) else {
        return false;
    };
    let pos = entity.base.pos;
    let me = cx.mob.base().pos;
    let (dx, dy, dz) = (pos.x - me.x, pos.y - me.y, pos.z - me.z);
    dx * dx + dy * dy + dz * dz < distance * distance
}

/// `Raider.pickUpItem` for the ominous banner: Paper's pickup event, the old head item's drop
/// chance, the banner on the head with a guaranteed drop, then the take animation.
fn pick_up_banner(mob: &mut MobCtx<'_>, item_entity: i32, stack: &ItemStack) -> bool {
    let event = EntityPickupItem {
        entity: mob.id,
        item_entity,
        item: ItemRef::of(stack),
        remaining: 0,
    };
    let hooks = mob.hooks();
    let scope = mob.world.context_ref().hook_scope();
    if matches!(
        hooks.ask(|hooks| hooks.entity_pickup_item(scope, &event)),
        Decision::Cancel
    ) {
        return false;
    }
    let head = mob.mob().mob.equipment.get(EquipmentSlot::Head).clone();
    let chance = mob.mob().mob.drop_chances.get(EquipmentSlot::Head);
    if !head.is_empty() && (mob.e().next_float() - 0.1).max(0.0) < chance {
        crate::entity::mob::pickup::drop_at_mob(mob, head);
    }
    crate::entity::mob::pickup::replace_item_slot(mob, EquipmentSlot::Head, stack.clone());
    mob.mob_mut().mob.drop_chances.set(EquipmentSlot::Head, 2.0);
    crate::entity::mob::pickup::finish_take(mob, item_entity, stack, stack.count());
    true
}

/// `Raider.pickUpItem`'s own branch, for the pickup goal and the mob's item pickup alike: a
/// raider of an active raid whose wave has no leader takes the ominous banner and leads
/// (`setLeader`, `setPatrolLeader`). `false` when this is not that case, so the kind's own
/// pickup applies; `true` also when the pickup event kept the item on the ground.
pub(crate) fn take_leader_banner(
    mob: &mut MobCtx<'_>,
    item_entity: i32,
    stack: &ItemStack,
) -> bool {
    if mob.mob().species.raider().is_none() || !is_ominous_banner(stack) {
        return false;
    }
    let uuid = mob.base().uuid;
    let Some(current) = current_raid(mob.world, uuid).filter(|current| current.raid.active) else {
        return false;
    };
    if wave_leader(mob.world, current.raid.id, current.wave).is_some() {
        return false;
    }
    if pick_up_banner(mob, item_entity, stack) {
        let _ = crate::village::raid_raider::set_wave_leader(
            mob.world,
            current.raid.id,
            current.wave,
            uuid,
        );
        let me = mob.id;
        if let Some(data) = raider_data(mob.world, me) {
            data.patrol_leader = true;
            data.patrolling = true;
        }
    }
    true
}

/// `ObtainRaidLeaderBannerGoal.tick`: within 1.414 blocks of the pursued banner, take it.
/// [`take_leader_banner`], otherwise the normal equip.
fn obtain_banner_tick(cx: &mut AiCx<'_, '_>, goal: &mut ObtainBanner) {
    let Some(pursued) = goal.pursued_banner else {
        return;
    };
    if !closer_than(cx, pursued, 1.414) {
        return;
    }
    let Some(stack) = item_stack(cx, pursued) else {
        return;
    };
    if !take_leader_banner(cx.mob, pursued, &stack)
        && crate::entity::mob::pickup::equip_item_if_possible(cx.mob, pursued)
    {
        crate::entity::mob::pickup::finish_take(cx.mob, pursued, &stack, stack.count());
    }
}

/// `RaiderCelebration.canUse`.
fn celebration_can_use_goal(cx: &mut AiCx<'_, '_>) -> bool {
    let alive = !cx.mob.mob().living.dead;
    let has_target = cx.mob.target().is_some();
    let current = current(cx);
    celebration_can_use(alive, has_target, current.as_ref())
}

/// `Raider.setCelebrating`: the synched `IS_CELEBRATING`.
fn set_celebrating_flag(mob: &mut MobCtx<'_>, celebrating: bool) {
    let type_id = mob.type_id();
    if let Some(slot) = index(type_id, "IS_CELEBRATING") {
        mob.base_mut()
            .data
            .set_typed(type_id, slot, DataValue::Boolean(celebrating));
    }
}

/// `RaiderCelebration.tick`: the celebration sound every `nextInt(50)` and a jump every
/// `nextInt(25)` (vanilla's `adjustedTickDelay(100)` and `(50)` halve when not every-tick).
fn celebration_tick(cx: &mut AiCx<'_, '_>) {
    let silent = cx.mob.base().silent;
    let passenger = cx.mob.base().vehicle.is_some();
    if !silent && cx.mob.e().next_int(50) == 0 {
        let sound = raider_kind_of(&cx.mob.mob().species)
            .map(celebrate_sound)
            .and_then(crate::entity::mob::sounds::sound_id);
        if let Some(sound) = sound {
            cx.mob.sound(sound, 1.0, 1.0);
        }
    }
    if !passenger && cx.mob.e().next_int(25) == 0 {
        cx.jump.jump();
    }
}

/// `RaiderMoveThroughVillageGoal.canUse`: drop the oldest visited, a valid raid, no target,
/// and a random unvisited village home.
fn move_through_can_use(cx: &mut AiCx<'_, '_>, goal: &mut MoveThroughVillage) -> bool {
    if goal.visited.len() > 2 {
        goal.visited.remove(0);
    }
    if !move_through_village_raid_ok(current(cx).as_ref()) {
        return false;
    }
    if cx.mob.target().is_some() {
        return false;
    }
    goal.poi_pos = find_unvisited_home(cx, &goal.visited);
    goal.poi_pos.is_some()
}

/// `PoiManager.getRandom(HOME, hasNotVisited, ANY, pos, 48, raider.random)`: the entity random
/// is lent out of the world so the POI index and it can be borrowed together.
fn find_unvisited_home(cx: &mut AiCx<'_, '_>, visited: &[BlockPos]) -> Option<BlockPos> {
    let pos = cx.mob.base().block_pos();
    let mut random = std::mem::replace(
        &mut cx.mob.world.context().entity_random,
        crate::util::java_random::JavaRandom::new(0),
    );
    let found = cx.mob.world.poi_manager().and_then(|manager| {
        manager.get_random(
            |kind| kind == crate::village::poi::PoiKind::Home,
            |poi| !visited.contains(&poi),
            crate::village::poi::Occupancy::Any,
            pos,
            48,
            &mut random,
        )
    });
    cx.mob.world.context().entity_random = random;
    found
}

/// `RaiderMoveThroughVillageGoal.canContinueToUse`.
fn move_through_can_continue(cx: &mut AiCx<'_, '_>, goal: &MoveThroughVillage) -> bool {
    if cx.nav.is_done() {
        return false;
    }
    let Some(poi) = goal.poi_pos else {
        return false;
    };
    let distance = f64::from(cx.mob.base().width) + 1.0;
    cx.mob.target().is_none()
        && !crate::entity::ai::navigation::closer_to_center_than(poi, cx.mob.base().pos, distance)
        && !goal.stuck
}

/// `RaiderMoveThroughVillageGoal.start`: reset the no-action time, then walk to the home.
fn move_through_start(cx: &mut AiCx<'_, '_>, goal: &mut MoveThroughVillage) {
    cx.mob.mob_mut().mob.body.no_action_time = 0;
    if let Some(poi) = goal.poi_pos {
        cx.nav.move_to_pos(
            cx.mob,
            f64::from(poi.x),
            f64::from(poi.y),
            f64::from(poi.z),
            MOVE_THROUGH_SPEED,
        );
    }
    goal.stuck = false;
}

/// `RaiderMoveThroughVillageGoal.tick`: when the path is done, try to step towards the home.
fn move_through_tick(cx: &mut AiCx<'_, '_>, goal: &mut MoveThroughVillage) {
    if !cx.nav.is_done() {
        return;
    }
    let Some(poi) = goal.poi_pos else {
        return;
    };
    let towards = crate::entity::ai::navigation::bottom_center(poi);
    let next = crate::entity::ai::random_pos::default_pos_towards(
        cx.mob,
        &*cx.nav,
        16,
        7,
        towards,
        move_through_angle(),
    );
    let next = next.or_else(|| {
        crate::entity::ai::random_pos::default_pos_towards(
            cx.mob,
            &*cx.nav,
            8,
            7,
            towards,
            std::f64::consts::FRAC_PI_2,
        )
    });
    match next {
        Some(pos) => {
            cx.nav
                .move_to_pos(cx.mob, pos.x, pos.y, pos.z, MOVE_THROUGH_SPEED);
        }
        None => goal.stuck = true,
    }
}

/// `RaiderMoveThroughVillageGoal.stop`: a home reached is remembered.
fn move_through_stop(cx: &mut AiCx<'_, '_>, goal: &mut MoveThroughVillage) {
    if let Some(poi) = goal.poi_pos
        && crate::entity::ai::navigation::closer_to_center_than(poi, cx.mob.base().pos, 1.0)
    {
        goal.visited.push(poi);
    }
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
