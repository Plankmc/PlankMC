//! `PiglinAi`'s shared parts (M11c1 PG): the anger rules both piglins and brutes use, the
//! memory access outside a brain tick ([`Mem`]), and the piglin's own one-shots.
//!
//! **Anger** (`setAngerTarget`): a target the piglin may attack ignoring line of sight
//! (`Sensor.isEntityAttackableIgnoringLineOfSight`) becomes its `angry_at` (its UUID, 600
//! ticks) and forgets `cant_reach_walk_target_since`; a hoglin target makes a piglin that hunts
//! stop hunting for a while (`hunted_recently` for 30 to 120 seconds, `L`); a player target with
//! `universal_anger` sets `universal_anger` for 600 ticks. `broadcastAngerTarget` passes the
//! target to every nearby adult piglin and brute that is nearer to it than to its own anger
//! target (a hoglin only to those that hunt, when it may be hunted).
//!
//! **One-shots**: `StartAdmiringItemIfSeen` (a `#piglin_loved` wanted item: admire for 119
//! ticks), `StopAdmiringIfItemTooFarAway` (9 blocks, nothing in the off hand),
//! `StopAdmiringIfTiredOfTryingToReachItem` (200 ticks, then no walking to admire for 200),
//! `StopHoldingItemIfNoLongerAdmiring` (not admiring, an off-hand item that blocks no attacks:
//! [`super::piglin::stop_holding_off_hand_item`] with bartering), `StartCelebratingIfTargetDead`
//! (300 ticks at the dead target's block, dancing a tenth of the time after a hoglin from a
//! random seeded with the game time; the target and the anger are forgotten unless it was a
//! player and `forgive_dead_players` is off), `RememberIfHoglinWasKilled`, `StartHuntingHoglin`
//! (an adult, when no visible adult piglin hunted recently: angry at the hoglin, told to the
//! others, everyone stops hunting for a while) and `GoToTargetLocation` (to a block next to the
//! location, `L`, unless within the close-enough distance).

use plank_types::BlockPos;

use crate::entity::EntityKind;
use crate::entity::EntityRef;
use crate::entity::ai::brain::behavior::{BehaviorNode, OneShotKind};
use crate::entity::ai::brain::behaviors::anger::{entity_by_uuid, uuid_of};
use crate::entity::ai::brain::behaviors::memory_ops::{
    nearest_target, other_target_much_further_away,
};
use crate::entity::ai::brain::behaviors::{distance_sqr, set_walk_and_look};
use crate::entity::ai::brain::memory::{Access, Memories, MemoryId, MemoryValue, PositionTracker};
use crate::entity::ai::sensing::Sensing;
use crate::entity::ai::targeting::TargetingConditions;
use crate::entity::ai::{AiCx, Navigator};
use crate::entity::mob::MobCtx;
use crate::entity::mob::species::Species;
use crate::entity::mob::state::AiNote;
use crate::loot::random::RandomSource;

/// `PiglinAi.ANGER_DURATION`.
pub const ANGER_DURATION: i64 = 600;
/// `PiglinAi.ADMIRE_DURATION`.
pub const ADMIRE_DURATION: i64 = 119;
/// `PiglinAi.TIME_BETWEEN_HUNTS` (30 to 120 seconds).
pub const TIME_BETWEEN_HUNTS: (i32, i32) = (600, 2400);
/// `PiglinAi.CELEBRATION_TIME`.
pub const CELEBRATION_TIME: i64 = 300;
/// `PiglinAi.PROBABILITY_OF_CELEBRATION_DANCE`.
const DANCE_CHANCE: f32 = 0.1;

// =============================================================================================
// Memories outside a brain tick
// =============================================================================================

/// A piglin's own memories in a hook: its brain (with its navigation) when the AI is attached,
/// else the AI inbox for writes; reads then find nothing (the hoglin's rule).
pub enum Mem<'a> {
    /// The brain's memories and the navigation.
    Brain(&'a mut Memories, Option<&'a mut dyn Navigator>),
    /// The AI inbox.
    Inbox,
}

impl Mem<'_> {
    /// The memories, when attached.
    pub fn memories(&self) -> Option<&Memories> {
        match self {
            Self::Brain(memories, _) => Some(memories),
            Self::Inbox => None,
        }
    }

    /// `hasMemoryValue`.
    pub fn has(&self, memory: MemoryId) -> bool {
        self.memories().is_some_and(|m| m.has(memory))
    }

    /// The entity in `memory`.
    pub fn entity(&self, memory: MemoryId) -> Option<EntityRef> {
        self.memories().and_then(|m| m.entity(memory))
    }

    /// The entities in `memory`.
    pub fn entities(&self, memory: MemoryId) -> Vec<EntityRef> {
        self.memories()
            .map_or_else(Vec::new, |m| m.entities(memory).to_vec())
    }

    /// `setMemoryWithExpiry` (`ttl` `None`: `setMemory`).
    pub fn set(
        &mut self,
        cx: &mut MobCtx<'_>,
        memory: MemoryId,
        value: MemoryValue,
        ttl: Option<i64>,
    ) {
        match self {
            Self::Brain(memories, _) => match ttl {
                Some(ttl) => memories.set_with_expiry(memory, value, ttl),
                None => memories.set(memory, value),
            },
            Self::Inbox => cx
                .mob_mut()
                .mob
                .ai_inbox
                .push(AiNote::SetMemory(memory, value, ttl)),
        }
    }

    /// `eraseMemory`.
    pub fn erase(&mut self, cx: &mut MobCtx<'_>, memory: MemoryId) {
        match self {
            Self::Brain(memories, _) => memories.erase(memory),
            Self::Inbox => cx.mob_mut().mob.ai_inbox.push(AiNote::EraseMemory(memory)),
        }
    }

    /// `getNavigation().stop()`.
    pub fn stop_navigation(&mut self, cx: &mut MobCtx<'_>) {
        match self {
            Self::Brain(_, Some(nav)) => nav.stop(),
            Self::Brain(_, None) => {}
            Self::Inbox => cx.mob_mut().mob.ai_inbox.push(AiNote::StopNavigation),
        }
    }

    /// `LandRandomPos.getPos(body, h, v)` (without a navigation: none).
    pub fn land_pos(&mut self, cx: &mut MobCtx<'_>, h: i32, v: i32) -> Option<plank_types::Vec3> {
        match self {
            Self::Brain(_, Some(nav)) => crate::entity::ai::random_pos::land_pos(cx, &**nav, h, v),
            _ => None,
        }
    }
}

/// Runs `f` with the piglin's own memories ([`Mem`]).
pub fn with_own<R>(cx: &mut MobCtx<'_>, f: impl FnOnce(&mut MobCtx<'_>, &mut Mem<'_>) -> R) -> R {
    let Some(mut ai) = cx.mob_mut().ai.take() else {
        return f(cx, &mut Mem::Inbox);
    };
    let result = {
        let crate::entity::ai::MobAi {
            brain, navigation, ..
        } = &mut *ai;
        match brain.as_deref_mut() {
            Some(brain) => f(
                cx,
                &mut Mem::Brain(&mut brain.memories, Some(navigation as &mut dyn Navigator)),
            ),
            None => f(cx, &mut Mem::Inbox),
        }
    };
    if let Some(entity) = cx.world.context().entities.get_mut(cx.id)
        && let EntityKind::Mob(mob) = &mut entity.kind
    {
        mob.ai = Some(ai);
    }
    result
}

/// Runs `f` with another piglin's context and brain memories; `None` when it is no stored mob
/// with an attached brain.
pub fn with_other<R>(
    cx: &mut MobCtx<'_>,
    entity: EntityRef,
    f: impl FnOnce(&mut MobCtx<'_>, &mut Mem<'_>) -> R,
) -> Option<R> {
    let EntityRef::Stored(id) = entity else {
        return None;
    };
    if id == cx.id {
        return None;
    }
    let entry = cx.world.context().entities.get_mut(id)?;
    let EntityKind::Mob(mob) = &mut entry.kind else {
        return None;
    };
    let mut ai = mob.ai.take()?;
    let result = {
        let mut other = MobCtx {
            world: &mut *cx.world,
            players: &mut *cx.players,
            id,
        };
        let crate::entity::ai::MobAi {
            brain, navigation, ..
        } = &mut *ai;
        brain.as_deref_mut().map(|brain| {
            f(
                &mut other,
                &mut Mem::Brain(&mut brain.memories, Some(navigation as &mut dyn Navigator)),
            )
        })
    };
    if let Some(entity) = cx.world.context().entities.get_mut(id)
        && let EntityKind::Mob(mob) = &mut entity.kind
    {
        mob.ai = Some(ai);
    }
    result
}

// =============================================================================================
// Anger
// =============================================================================================

/// `AbstractPiglin.canHunt`: a piglin that may hunt; never a brute.
pub fn can_hunt(cx: &MobCtx<'_>) -> bool {
    match &cx.mob().species {
        Species::Piglin(data) => !data.cannot_hunt,
        _ => false,
    }
}

fn type_name(cx: &MobCtx<'_>, entity: EntityRef) -> &'static str {
    cx.living(entity)
        .and_then(|f| crate::entity::types::type_name(f.type_id))
        .unwrap_or("")
}

/// `Sensor.isEntityAttackableIgnoringLineOfSight(level, body, target)`.
pub fn attackable_ignoring_sight(cx: &mut MobCtx<'_>, mem: &Mem<'_>, target: EntityRef) -> bool {
    let Some(facts) = cx.living(target) else {
        return false;
    };
    let range = cx.attribute(crate::entity::ai::brain::memory::FOLLOW_RANGE);
    let mut conditions = TargetingConditions::combat()
        .range(range)
        .ignore_line_of_sight();
    if mem.entity(MemoryId::AttackTarget) == Some(target) {
        conditions = conditions.ignore_invisibility_testing();
    }
    conditions.test(cx, Some(&mut Sensing::default()), &facts)
}

/// `BehaviorUtils.getLivingEntityFromUUIDMemory(body, ANGRY_AT)`.
pub fn angry_at(cx: &MobCtx<'_>, mem: &Mem<'_>) -> Option<EntityRef> {
    match mem.memories()?.get(MemoryId::AngryAt)? {
        MemoryValue::Uuid(uuid) => entity_by_uuid(cx, *uuid),
        _ => None,
    }
}

/// `dontKillAnyMoreHoglinsForAWhile`.
pub fn dont_kill_any_more_hoglins(cx: &mut MobCtx<'_>, mem: &mut Mem<'_>) {
    let (min, max) = TIME_BETWEEN_HUNTS;
    let ttl = cx.l().next_int_bounded(max - min + 1) + min;
    mem.set(
        cx,
        MemoryId::HuntedRecently,
        MemoryValue::Bool(true),
        Some(i64::from(ttl)),
    );
}

/// `setAngerTarget` (see the module documentation).
pub fn set_anger_target(cx: &mut MobCtx<'_>, mem: &mut Mem<'_>, target: EntityRef) {
    if !attackable_ignoring_sight(cx, mem, target) {
        return;
    }
    let Some(uuid) = uuid_of(cx, target) else {
        return;
    };
    mem.erase(cx, MemoryId::CantReachWalkTargetSince);
    mem.set(
        cx,
        MemoryId::AngryAt,
        MemoryValue::Uuid(uuid),
        Some(ANGER_DURATION),
    );
    let name = type_name(cx, target);
    if name == "minecraft:hoglin" && can_hunt(cx) {
        dont_kill_any_more_hoglins(cx, mem);
    }
    if matches!(target, EntityRef::Player(_)) && cx.rules().universal_anger {
        mem.set(
            cx,
            MemoryId::UniversalAnger,
            MemoryValue::Bool(true),
            Some(ANGER_DURATION),
        );
    }
}

/// `setAngerTargetIfCloserThanCurrent`.
pub fn set_anger_target_if_closer(cx: &mut MobCtx<'_>, mem: &mut Mem<'_>, target: EntityRef) {
    let current = angry_at(cx, mem);
    let body = cx.base().pos;
    let nearest = nearest_target(cx, body, current, target);
    if current != Some(nearest) {
        set_anger_target(cx, mem, nearest);
    }
}

/// `getNearestVisibleTargetablePlayer`.
fn nearest_targetable_player(mem: &Mem<'_>) -> Option<EntityRef> {
    mem.entity(MemoryId::NearestVisibleAttackablePlayer)
}

/// `setAngerTargetToNearestTargetablePlayerIfFound`.
pub fn set_anger_target_to_nearest_player(
    cx: &mut MobCtx<'_>,
    mem: &mut Mem<'_>,
    fallback: EntityRef,
) {
    let target = nearest_targetable_player(mem).unwrap_or(fallback);
    set_anger_target(cx, mem, target);
}

/// `broadcastAngerTarget` (see the module documentation).
pub fn broadcast_anger_target(cx: &mut MobCtx<'_>, mem: &Mem<'_>, target: EntityRef) {
    let hoglin = type_name(cx, target) == "minecraft:hoglin";
    let huntable = match target {
        EntityRef::Stored(id) => match cx.world.context_ref().entities.get(id).map(|e| &e.kind) {
            Some(EntityKind::Mob(mob)) => super::hoglin::can_be_hunted(mob),
            _ => false,
        },
        EntityRef::Player(_) => false,
    };
    for piglin in mem.entities(MemoryId::NearbyAdultPiglins) {
        with_other(cx, piglin, |other, mem| {
            if hoglin && (!can_hunt(other) || !huntable) {
                return;
            }
            set_anger_target_if_closer(other, mem, target);
        });
    }
}

/// `broadcastUniversalAnger`.
pub fn broadcast_universal_anger(cx: &mut MobCtx<'_>, mem: &Mem<'_>) {
    for piglin in mem.entities(MemoryId::NearbyAdultPiglins) {
        with_other(cx, piglin, |other, mem| {
            if let Some(player) = nearest_targetable_player(mem) {
                set_anger_target(other, mem, player);
            }
        });
    }
}

/// How a retaliation spreads: a player attacker under universal anger raises every
/// piglin, any other attacker is passed straight to the neighbours.
enum RetaliationRoute {
    /// The nearest targetable player becomes the anger target, then universal anger
    /// is broadcast.
    Universal,
    /// The attacker itself becomes the anger target, then its target is broadcast.
    Direct,
}

/// `maybeRetaliate(level, body, attacker)`: unless avoiding, an attacker it may attack (not
/// much further than its attack target) becomes its anger target, told to the others (a player
/// with `universal_anger`: the nearest targetable player, and universal anger for the others).
pub fn maybe_retaliate(
    cx: &mut MobCtx<'_>,
    mem: &mut Mem<'_>,
    attacker: EntityRef,
    avoiding: bool,
) {
    // The strike-back tests short-circuit in order: while avoiding, or against an
    // attacker it may not attack, the distance test never runs; and no anger target
    // is set for an attacker much further away than the current target.
    let (body, current_target) = (cx.base().pos, mem.entity(MemoryId::AttackTarget));
    let strike_back = !avoiding
        && attackable_ignoring_sight(cx, mem, attacker)
        && !other_target_much_further_away(cx, body, current_target, attacker, 4.0);
    if !strike_back {
        return;
    }
    let route = if matches!(attacker, EntityRef::Player(_)) && cx.rules().universal_anger {
        RetaliationRoute::Universal
    } else {
        RetaliationRoute::Direct
    };
    match route {
        RetaliationRoute::Universal => raise_universal_anger(cx, mem, attacker),
        RetaliationRoute::Direct => raise_direct_anger(cx, mem, attacker),
    }
}

/// Universal retaliation: the nearest targetable player takes the anger, and that
/// anger is then broadcast to every piglin.
fn raise_universal_anger(cx: &mut MobCtx<'_>, mem: &mut Mem<'_>, attacker: EntityRef) {
    set_anger_target_to_nearest_player(cx, mem, attacker);
    broadcast_universal_anger(cx, mem);
}

/// Direct retaliation: the attacker itself takes the anger, and its anger target is
/// then broadcast to the neighbouring piglins.
fn raise_direct_anger(cx: &mut MobCtx<'_>, mem: &mut Mem<'_>, attacker: EntityRef) {
    set_anger_target(cx, mem, attacker);
    broadcast_anger_target(cx, mem, attacker);
}

// =============================================================================================
// The one-shots
// =============================================================================================

fn offhand_empty(cx: &AiCx<'_, '_>) -> bool {
    cx.mob
        .mob()
        .mob
        .equipment
        .get(plank_items::components::equippable::EquipmentSlot::Offhand)
        .is_empty()
}

/// `StartAdmiringItemIfSeen.create(admireDuration)` (see the module documentation).
#[derive(Debug, Clone, PartialEq)]
pub struct StartAdmiringItemIfSeen {
    /// `admireDuration`.
    pub duration: i64,
}

impl Default for StartAdmiringItemIfSeen {
    fn default() -> Self {
        Self {
            duration: ADMIRE_DURATION,
        }
    }
}

const START_ADMIRING: &[Access] = &[
    Access::Present(MemoryId::NearestVisibleWantedItem),
    Access::Absent(MemoryId::AdmiringItem),
    Access::Absent(MemoryId::AdmiringDisabled),
    Access::Absent(MemoryId::DisableWalkToAdmireItem),
];

impl StartAdmiringItemIfSeen {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[
        MemoryId::NearestVisibleWantedItem,
        MemoryId::AdmiringItem,
        MemoryId::AdmiringDisabled,
        MemoryId::DisableWalkToAdmireItem,
    ];

    /// The node.
    pub const fn node(duration: i64) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::StartAdmiringItemIfSeen(Self { duration }))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(START_ADMIRING) {
            return false;
        }
        let Some(EntityRef::Stored(id)) = memories.entity(MemoryId::NearestVisibleWantedItem)
        else {
            return false;
        };
        let loved = match cx.mob.world.context_ref().entities.get(id).map(|e| &e.kind) {
            Some(EntityKind::Item(item)) => super::piglin::is_loved_item(item.stack()),
            _ => false,
        };
        if !loved {
            return false;
        }
        memories.set_with_expiry(
            MemoryId::AdmiringItem,
            MemoryValue::Bool(true),
            self.duration,
        );
        true
    }
}

/// `StopAdmiringIfItemTooFarAway.create(maxDistanceToItem)` (see the module documentation).
#[derive(Debug, Clone, PartialEq)]
pub struct StopAdmiringIfItemTooFarAway {
    /// `maxDistanceToItem`.
    pub max_distance: i32,
}

impl Default for StopAdmiringIfItemTooFarAway {
    fn default() -> Self {
        Self { max_distance: 9 }
    }
}

impl StopAdmiringIfItemTooFarAway {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] =
        &[MemoryId::AdmiringItem, MemoryId::NearestVisibleWantedItem];

    /// The node.
    pub const fn node(max_distance: i32) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::StopAdmiringIfItemTooFarAway(Self {
            max_distance,
        }))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(&[
            Access::Present(MemoryId::AdmiringItem),
            Access::Registered(MemoryId::NearestVisibleWantedItem),
        ]) {
            return false;
        }
        if !offhand_empty(cx) {
            return false;
        }
        let max = f64::from(self.max_distance);
        let near = match memories.entity(MemoryId::NearestVisibleWantedItem) {
            Some(EntityRef::Stored(id)) => {
                crate::entity::ai::brain::behaviors::items::item_position(cx, id)
                    .is_some_and(|at| distance_sqr(at, cx.mob.base().pos) < max * max)
            }
            _ => false,
        };
        if near {
            return false;
        }
        memories.erase(MemoryId::AdmiringItem);
        true
    }
}

/// `StopAdmiringIfTiredOfTryingToReachItem.create(maxTimeToReachItem, disableTime)` (see the
/// module documentation).
#[derive(Debug, Clone, PartialEq)]
pub struct StopAdmiringIfTiredOfTryingToReachItem {
    /// `maxTimeToReachItem`.
    pub max_time: i32,
    /// `disableTime`.
    pub disable_time: i64,
}

impl Default for StopAdmiringIfTiredOfTryingToReachItem {
    fn default() -> Self {
        Self {
            max_time: 200,
            disable_time: 200,
        }
    }
}

impl StopAdmiringIfTiredOfTryingToReachItem {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[
        MemoryId::AdmiringItem,
        MemoryId::NearestVisibleWantedItem,
        MemoryId::TimeTryingToReachAdmireItem,
        MemoryId::DisableWalkToAdmireItem,
    ];

    /// The node.
    pub const fn node(max_time: i32, disable_time: i64) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::StopAdmiringIfTiredOfTryingToReachItem(Self {
            max_time,
            disable_time,
        }))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(&[
            Access::Present(MemoryId::AdmiringItem),
            Access::Present(MemoryId::NearestVisibleWantedItem),
            Access::Registered(MemoryId::TimeTryingToReachAdmireItem),
            Access::Registered(MemoryId::DisableWalkToAdmireItem),
        ]) {
            return false;
        }
        if !offhand_empty(cx) {
            return false;
        }
        match memories.int(MemoryId::TimeTryingToReachAdmireItem) {
            None => memories.set(MemoryId::TimeTryingToReachAdmireItem, MemoryValue::Int(0)),
            Some(time) if time > self.max_time => {
                memories.erase(MemoryId::AdmiringItem);
                memories.erase(MemoryId::TimeTryingToReachAdmireItem);
                memories.set_with_expiry(
                    MemoryId::DisableWalkToAdmireItem,
                    MemoryValue::Bool(true),
                    self.disable_time,
                );
            }
            Some(time) => {
                memories.set(
                    MemoryId::TimeTryingToReachAdmireItem,
                    MemoryValue::Int(time + 1),
                );
            }
        }
        true
    }
}

/// `StopHoldingItemIfNoLongerAdmiring.create()` (see the module documentation).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StopHoldingItemIfNoLongerAdmiring;

impl StopHoldingItemIfNoLongerAdmiring {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[MemoryId::AdmiringItem];

    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::StopHoldingItemIfNoLongerAdmiring(Self))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if memories.has(MemoryId::AdmiringItem) {
            return false;
        }
        let off = cx
            .mob
            .mob()
            .mob
            .equipment
            .get(plank_items::components::equippable::EquipmentSlot::Offhand);
        if off.is_empty() || off.has(plank_items::ComponentType::BLOCKS_ATTACKS) {
            return false;
        }
        let AiCx { mob, nav, .. } = cx;
        super::piglin::stop_holding_off_hand_item(
            mob,
            &mut Mem::Brain(memories, Some(&mut **nav)),
            true,
        );
        true
    }
}

/// `wantsToDance(body, killedTarget)`: a hoglin, then a tenth of the time from a random seeded
/// with the game time.
fn wants_to_dance(cx: &AiCx<'_, '_>, target: EntityRef) -> bool {
    if type_name(cx.mob, target) != "minecraft:hoglin" {
        return false;
    }
    let mut random = crate::loot::random::LegacyRandom::new(cx.mob.game_time());
    crate::loot::random::RandomSource::next_float(&mut random) < DANCE_CHANCE
}

/// `StartCelebratingIfTargetDead.create(celebrateDuration, wantsToDance)` (see the module
/// documentation).
#[derive(Debug, Clone, PartialEq)]
pub struct StartCelebratingIfTargetDead {
    /// `celebrateDuration`.
    pub duration: i64,
}

impl Default for StartCelebratingIfTargetDead {
    fn default() -> Self {
        Self {
            duration: CELEBRATION_TIME,
        }
    }
}

const START_CELEBRATING: &[Access] = &[
    Access::Present(MemoryId::AttackTarget),
    Access::Registered(MemoryId::AngryAt),
    Access::Absent(MemoryId::CelebrateLocation),
    Access::Registered(MemoryId::Dancing),
];

impl StartCelebratingIfTargetDead {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[
        MemoryId::AttackTarget,
        MemoryId::AngryAt,
        MemoryId::CelebrateLocation,
        MemoryId::Dancing,
    ];

    /// The node.
    pub const fn node(duration: i64) -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::StartCelebratingIfTargetDead(Self { duration }))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(START_CELEBRATING) {
            return false;
        }
        let Some(target) = memories.entity(MemoryId::AttackTarget) else {
            return false;
        };
        let Some(facts) = cx.mob.living(target) else {
            return false;
        };
        if facts.alive {
            return false;
        }
        if wants_to_dance(cx, target) {
            memories.set_with_expiry(MemoryId::Dancing, MemoryValue::Bool(true), self.duration);
        }
        let at = crate::entity::ai::brain::behaviors::containing(facts.pos);
        memories.set_with_expiry(
            MemoryId::CelebrateLocation,
            MemoryValue::Pos(at),
            self.duration,
        );
        if !facts.is_player || cx.mob.rules().forgive_dead_players {
            memories.erase(MemoryId::AttackTarget);
            memories.erase(MemoryId::AngryAt);
        }
        true
    }
}

/// `RememberIfHoglinWasKilled.create()` (see the module documentation).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RememberIfHoglinWasKilled;

impl RememberIfHoglinWasKilled {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[MemoryId::AttackTarget, MemoryId::HuntedRecently];

    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::RememberIfHoglinWasKilled(Self))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(&[
            Access::Present(MemoryId::AttackTarget),
            Access::Registered(MemoryId::HuntedRecently),
        ]) {
            return false;
        }
        let Some(target) = memories.entity(MemoryId::AttackTarget) else {
            return false;
        };
        let dead_hoglin = cx.mob.living(target).is_some_and(|f| {
            !f.alive && crate::entity::types::type_name(f.type_id) == Some("minecraft:hoglin")
        });
        if dead_hoglin {
            let (min, max) = TIME_BETWEEN_HUNTS;
            let ttl = cx.mob.l().next_int_bounded(max - min + 1) + min;
            memories.set_with_expiry(
                MemoryId::HuntedRecently,
                MemoryValue::Bool(true),
                i64::from(ttl),
            );
        }
        true
    }
}

/// `StartHuntingHoglin.create()` (see the module documentation).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StartHuntingHoglin;

const START_HUNTING: &[Access] = &[
    Access::Present(MemoryId::NearestVisibleHuntableHoglin),
    Access::Absent(MemoryId::AngryAt),
    Access::Absent(MemoryId::HuntedRecently),
    Access::Registered(MemoryId::NearestVisibleAdultPiglins),
];

impl StartHuntingHoglin {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[
        MemoryId::NearestVisibleHuntableHoglin,
        MemoryId::AngryAt,
        MemoryId::HuntedRecently,
        MemoryId::NearestVisibleAdultPiglins,
    ];

    /// The node.
    pub const fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::StartHuntingHoglin(Self))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(START_HUNTING) || cx.mob.mob().is_baby() {
            return false;
        }
        let piglins = memories
            .entities(MemoryId::NearestVisibleAdultPiglins)
            .to_vec();
        let hunted = piglins.iter().any(|&piglin| {
            with_other(cx.mob, piglin, |_, mem| mem.has(MemoryId::HuntedRecently)).unwrap_or(false)
        });
        if hunted {
            return false;
        }
        let Some(target) = memories.entity(MemoryId::NearestVisibleHuntableHoglin) else {
            return false;
        };
        let AiCx { mob, nav, .. } = cx;
        let mem = &mut Mem::Brain(memories, Some(&mut **nav));
        set_anger_target(mob, mem, target);
        dont_kill_any_more_hoglins(mob, mem);
        broadcast_anger_target(mob, mem, target);
        for piglin in piglins {
            with_other(mob, piglin, |other, mem| {
                dont_kill_any_more_hoglins(other, mem);
            });
        }
        true
    }
}

/// `GoToTargetLocation.create(locationMemory, closeEnoughDist, speedModifier)` (see the module
/// documentation).
#[derive(Debug, Clone, PartialEq)]
pub struct GoToTargetLocation {
    /// `locationMemory`.
    pub memory: MemoryId,
    /// `closeEnoughDist`.
    pub close_enough: i32,
    /// `speedModifier`.
    pub speed: f32,
}

impl Default for GoToTargetLocation {
    fn default() -> Self {
        Self {
            memory: MemoryId::CelebrateLocation,
            close_enough: 2,
            speed: 1.0,
        }
    }
}

impl GoToTargetLocation {
    /// The memories its accessors read (the location's is the parameter's: the celebrate
    /// location of the piglin's).
    pub const REQUIRED: &'static [MemoryId] = &[
        MemoryId::CelebrateLocation,
        MemoryId::AttackTarget,
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
    ];

    /// The one-shot.
    pub const fn kind(memory: MemoryId, close_enough: i32, speed: f32) -> OneShotKind {
        OneShotKind::GoToTargetLocation(Self {
            memory,
            close_enough,
            speed,
        })
    }

    /// The node.
    pub const fn node(memory: MemoryId, close_enough: i32, speed: f32) -> BehaviorNode {
        BehaviorNode::OneShot(Self::kind(memory, close_enough, speed))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.accessors(&[
            Access::Present(self.memory),
            Access::Absent(MemoryId::AttackTarget),
            Access::Absent(MemoryId::WalkTarget),
            Access::Registered(MemoryId::LookTarget),
        ]) {
            return false;
        }
        let Some(location) = memories.pos(self.memory) else {
            return false;
        };
        let body = cx.mob.base().block_pos();
        let (dx, dy, dz) = (
            f64::from(location.x - body.x),
            f64::from(location.y - body.y),
            f64::from(location.z - body.z),
        );
        let close = f64::from(self.close_enough);
        if dx * dx + dy * dy + dz * dz >= close * close {
            let ox = cx.mob.l().next_int_bounded(3) - 1;
            let oz = cx.mob.l().next_int_bounded(3) - 1;
            let target = BlockPos::new(location.x + ox, location.y, location.z + oz);
            set_walk_and_look(
                memories,
                PositionTracker::Block(target),
                self.speed,
                self.close_enough,
            );
        }
        true
    }
}
